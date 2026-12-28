#!/usr/bin/env python3
"""Writes the Word rule documents of the test corpus into tests/corpus/word-rules/.

Each document isolates one layout rule that ECMA-376 and [MS-OI29500] leave open, so that
a reference render made by Microsoft Word (scripts/windows/make-reference.ps1) shows what
Word does. The markup is written from ECMA-376 Part 1 and [MS-DOCX]; nothing is copied
from documents made by other software.

    make-rule-docs.py           write every document
    make-rule-docs.py --check   fail if a committed document is missing, stale or unknown, or
                                SOURCES.md's word-rules rows are not the ones --list prints
    make-rule-docs.py --list    print the SOURCES.md row of every document

A rule that depends on a document-wide setting (the compatibility mode, a w:compat flag)
gets one document per setting, named after it. Every case inside a document is labelled
in its own text, so the reference PDF says which case each line belongs to.

The ZIP entries are stored uncompressed with fixed timestamps, so the bytes depend
neither on the platform's zlib nor on the time the script ran.
"""

from __future__ import annotations

import argparse
import dataclasses
import hashlib
import itertools
import re
import struct
import sys
import zipfile
import zlib
from collections.abc import Callable
from dataclasses import dataclass
from io import BytesIO
from pathlib import Path
from xml.parsers import expat
from xml.sax.saxutils import escape

ROOT = Path(__file__).resolve().parent.parent
OUT_DIR = ROOT / "tests" / "corpus" / "word-rules"
SOURCES = ROOT / "tests" / "corpus" / "SOURCES.md"

W_NS = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
R_NS = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
WORD_URI = "http://schemas.microsoft.com/office/word"
W14_NS = "http://schemas.microsoft.com/office/word/2010/wordml"
MC_NS = "http://schemas.openxmlformats.org/markup-compatibility/2006"
# VML and its Office and Word extensions, for pictures in w:pict (ECMA-376 Part 4, §14).
V_NS = "urn:schemas-microsoft-com:vml"
O_NS = "urn:schemas-microsoft-com:office:office"
W10_NS = "urn:schemas-microsoft-com:office:word"
# DrawingML in a document (ECMA-376 Part 1, §20.4): its pictures, and the shapes and text
# boxes of Word 2010 and later ([MS-ODRAWXML] 2.3.4), which Word writes in mc:Choice.
WP_NS = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
WPS_NS = "http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
PIC_NS = "http://schemas.openxmlformats.org/drawingml/2006/picture"
REL = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
CT_W = "application/vnd.openxmlformats-officedocument.wordprocessingml"

# A4 with 1 inch margins: the text column is 9026 twips (451.3 pt) wide and the body
# 13958 twips (697.9 pt) tall.
PAGE_W, PAGE_H, MARGIN = 11906, 16838, 1440
TEXT_W = PAGE_W - 2 * MARGIN

GREY = "D9D9D9"
DARK_GREY = "BFBFBF"


# Markup helpers. Element order inside pPr, rPr, tblPr and tcPr follows the sequences of
# ECMA-376 Part 1 (transitional schema); Word rejects documents that break them.


def attr(value: object) -> str:
    return escape(str(value), {'"': "&quot;"})


def twips(points: float) -> int:
    value = points * 20
    if value != int(value):
        raise ValueError(f"{points} pt is not a whole number of twips")
    return int(value)


def half_points(points: float) -> int:
    value = points * 2
    if value != int(value):
        raise ValueError(f"{points} pt is not a whole number of half-points")
    return int(value)


def rpr(font: str | None = None, size: float | None = None, toggles: str = "") -> str:
    """Run properties; toggles (w:b, w:i, w:smallCaps ...) go between w:rFonts and w:sz,
    in the order of the schema."""
    parts = []
    if font:
        f = attr(font)
        parts.append(f'<w:rFonts w:ascii="{f}" w:hAnsi="{f}" w:eastAsia="{f}" w:cs="{f}"/>')
    if toggles:
        parts.append(toggles)
    if size is not None:
        hp = half_points(size)
        parts.append(f'<w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/>')
    return f"<w:rPr>{''.join(parts)}</w:rPr>" if parts else ""


def text(value: str) -> str:
    return f'<w:t xml:space="preserve">{escape(value)}</w:t>'


def run(value: str, font: str | None = None, size: float | None = None, toggles: str = "") -> str:
    return f"<w:r>{rpr(font, size, toggles)}{text(value)}</w:r>"


def lines(values: list[str], font: str | None = None, size: float | None = None) -> str:
    """One run whose lines are separated by line breaks (w:br)."""
    inner = "<w:br/>".join(text(v) for v in values)
    return f"<w:r>{rpr(font, size)}{inner}</w:r>"


def line_break_run() -> str:
    return "<w:r><w:br/></w:r>"


def tab(font: str | None = None, size: float | None = None) -> str:
    return f"<w:r>{rpr(font, size)}<w:tab/></w:r>"


def page_break_run() -> str:
    return '<w:r><w:br w:type="page"/></w:r>'


def spacing(
    before: float | None = None,
    after: float | None = None,
    line: tuple[str, float] | None = None,
    before_auto: bool = False,
    after_auto: bool = False,
    before_lines: int | None = None,
) -> str:
    """line is ("exact" | "atLeast", points) or ("auto", w:line, where 240 is one line);
    before_lines is in hundredths of a line."""
    a = []
    if before is not None:
        a.append(f'w:before="{twips(before)}"')
    if before_lines is not None:
        a.append(f'w:beforeLines="{before_lines}"')
    if before_auto:
        a.append('w:beforeAutospacing="1"')
    if after is not None:
        a.append(f'w:after="{twips(after)}"')
    if after_auto:
        a.append('w:afterAutospacing="1"')
    if line is not None:
        rule, value = line
        amount = int(value) if rule == "auto" else twips(value)
        a.append(f'w:line="{amount}" w:lineRule="{rule}"')
    return f"<w:spacing {' '.join(a)}/>"


def ppr(
    *,
    p_style: str | None = None,
    keep_next: bool = False,
    keep_lines: bool = False,
    page_break_before: bool = False,
    widow_control: bool | None = None,
    list_item: tuple[int, int] | None = None,
    num_pr: str | None = None,
    borders: str | None = None,
    shading: str | None = None,
    tabs: list[tuple[str, int] | tuple[str, int, str]] | None = None,
    space: str | None = None,
    ind: dict[str, int] | None = None,
    jc: str | None = None,
    mark: str | None = None,
    sect: str | None = None,
) -> str:
    """mark is the content of the paragraph mark's w:rPr; borders is a w:pBdr; shading is the
    colour of a plain fill or a whole w:shd."""
    parts = []
    if p_style:
        parts.append(f'<w:pStyle w:val="{p_style}"/>')
    if keep_next:
        parts.append("<w:keepNext/>")
    if keep_lines:
        parts.append("<w:keepLines/>")
    if page_break_before:
        parts.append("<w:pageBreakBefore/>")
    if widow_control is not None:
        parts.append("<w:widowControl/>" if widow_control else '<w:widowControl w:val="0"/>')
    if list_item is not None:
        num_id, ilvl = list_item
        parts.append(f'<w:numPr><w:ilvl w:val="{ilvl}"/><w:numId w:val="{num_id}"/></w:numPr>')
    if num_pr is not None:
        parts.append(f"<w:numPr>{num_pr}</w:numPr>")
    if borders:
        parts.append(borders)
    if shading:
        parts.append(shading if shading.startswith("<")
                     else f'<w:shd w:val="clear" w:color="auto" w:fill="{shading}"/>')
    if tabs:
        # A stop is (w:val, w:pos) or (w:val, w:pos, w:leader).
        stops = "".join(
            f'<w:tab w:val="{stop[0]}"'
            + (f' w:leader="{stop[2]}"' if len(stop) > 2 else "")
            + f' w:pos="{stop[1]}"/>'
            for stop in tabs
        )
        parts.append(f"<w:tabs>{stops}</w:tabs>")
    if space:
        parts.append(space)
    if ind:
        parts.append("<w:ind " + " ".join(f'w:{k}="{v}"' for k, v in ind.items()) + "/>")
    if jc:
        parts.append(f'<w:jc w:val="{jc}"/>')
    if mark:
        parts.append(f"<w:rPr>{mark}</w:rPr>")
    if sect:
        parts.append(sect)
    return f"<w:pPr>{''.join(parts)}</w:pPr>" if parts else ""


def para(content: str = "", **props) -> str:
    return f"<w:p>{ppr(**props)}{content}</w:p>"


def sect_pr() -> str:
    """A4 portrait, 1 inch margins, header and footer 0.5 inch from the edge, one column."""
    return (
        "<w:sectPr>"
        f'<w:pgSz w:w="{PAGE_W}" w:h="{PAGE_H}"/>'
        f'<w:pgMar w:top="{MARGIN}" w:right="{MARGIN}" w:bottom="{MARGIN}" w:left="{MARGIN}"'
        ' w:header="708" w:footer="708" w:gutter="0"/>'
        '<w:cols w:space="708"/>'
        '<w:docGrid w:linePitch="360"/>'
        "</w:sectPr>"
    )


def section(
    *,
    kind: str | None = None,
    refs: tuple[tuple[str, str, str], ...] = (),
    page_start: int | None = None,
    margins: tuple[int, int] = (MARGIN, MARGIN),
    page_format: str | None = None,
    title_page: bool = False,
    size: tuple[int, int] = (PAGE_W, PAGE_H),
    sides: tuple[int, int] = (MARGIN, MARGIN),
    header_distance: int = 708,
    footer_distance: int = 708,
    grid: str = '<w:docGrid w:linePitch="360"/>',
    notes: str = "",
    gutter: int = 0,
    cols: str = '<w:cols w:space="708"/>',
    orient: str | None = None,
) -> str:
    """A section's properties: A4 portrait as sect_pr(), with a start type (w:type), header
    and footer references as (headerReference or footerReference, w:type, part name), a
    first page number and the top and bottom margins (negative for a fixed body edge); the
    format of its page numbers (w:pgNumType w:fmt) and a title page (w:titlePg); another
    page size, left and right margins and distances of the header and the footer from the
    edge, in twips;
    another document grid (w:docGrid); the section's w:footnotePr and w:endnotePr
    (section_notes()); a gutter, in twips; other columns (w:cols, columns()) and the page's
    orientation (w:orient)."""
    references = "".join(
        f'<w:{element} w:type="{ref_type}" r:id="{part_id(name)}"/>'
        for element, ref_type, name in refs
    ) + notes
    start = f'<w:type w:val="{kind}"/>' if kind else ""
    numbers = f'<w:pgNumType w:start="{page_start}"/>' if page_start is not None else ""
    if page_format is not None:
        first = f' w:start="{page_start}"' if page_start is not None else ""
        numbers = f'<w:pgNumType w:fmt="{page_format}"{first}/>'
    title = "<w:titlePg/>" if title_page else ""
    top, bottom = margins
    left, right = sides
    return (
        f"<w:sectPr>{references}{start}"
        f'<w:pgSz w:w="{size[0]}" w:h="{size[1]}"'
        + (f' w:orient="{orient}"' if orient else "") + "/>"
        f'<w:pgMar w:top="{top}" w:right="{right}" w:bottom="{bottom}" w:left="{left}"'
        f' w:header="{header_distance}" w:footer="{footer_distance}" w:gutter="{gutter}"/>'
        f'{numbers}{cols}{title}{grid}'
        "</w:sectPr>"
    )


def part_id(name: str) -> str:
    """The relationship id of a header or footer part: rIdheader1 for header1.xml."""
    return "rId" + name.rsplit(".", 1)[0]


def header_part(name: str, paragraphs: str) -> tuple[str, str]:
    """A header (header*.xml) or footer (footer*.xml) part holding these paragraphs."""
    root = "hdr" if name.startswith("header") else "ftr"
    return name, f"<w:{root} {namespaces(paragraphs)}>{paragraphs}</w:{root}>"


def namespaces(content: str) -> str:
    """The namespace declarations of a part's root element for the prefixes its content
    uses: w and r always, the others only when an element of theirs occurs."""
    declared = f'xmlns:w="{W_NS}" xmlns:r="{R_NS}"'
    if "<w14:" in content:
        # Word 2010's run properties, which an application that does not know them ignores
        # (ECMA-376 Part 3, mc:Ignorable).
        declared += f' xmlns:w14="{W14_NS}" xmlns:mc="{MC_NS}" mc:Ignorable="w14"'
    if "<v:" in content:
        declared += f' xmlns:v="{V_NS}" xmlns:o="{O_NS}" xmlns:w10="{W10_NS}"'
    if "<wp:" in content:
        declared += f' xmlns:wp="{WP_NS}"'
    if "<wps:" in content:
        declared += f' xmlns:wps="{WPS_NS}"'
    if "<mc:" in content and "xmlns:mc=" not in declared:
        declared += f' xmlns:mc="{MC_NS}"'
    return declared


def page_field() -> str:
    """The current page number, as a simple field."""
    return '<w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple>'


def border(side: str) -> str:
    return f'<w:{side} w:val="single" w:sz="4" w:space="0" w:color="000000"/>'


def table(
    cells: list[str],
    grid: list[int],
    *,
    ind: int | None = 0,
    jc: str | None = None,
    margins: tuple[int, int] | None = (108, 108),
    first_cell_left: int | None = None,
) -> str:
    """A one-row table with fixed layout, single 0.5 pt borders and the given grid.

    cells holds the paragraphs of each cell. ind None leaves tblInd out, so the table
    style's value applies; margins None leaves tblCellMar out. first_cell_left gives the
    first cell its own left margin (tcMar).
    """
    if len(cells) != len(grid):
        raise ValueError("one cell per grid column")
    tbl_pr = [f'<w:tblW w:w="{sum(grid)}" w:type="dxa"/>']
    if jc:
        tbl_pr.append(f'<w:jc w:val="{jc}"/>')
    if ind is not None:
        tbl_pr.append(f'<w:tblInd w:w="{ind}" w:type="dxa"/>')
    sides = ("top", "left", "bottom", "right", "insideH", "insideV")
    tbl_pr.append("<w:tblBorders>" + "".join(border(s) for s in sides) + "</w:tblBorders>")
    tbl_pr.append('<w:tblLayout w:type="fixed"/>')
    if margins is not None:
        left, right = margins
        tbl_pr.append(
            "<w:tblCellMar>"
            f'<w:left w:w="{left}" w:type="dxa"/><w:right w:w="{right}" w:type="dxa"/>'
            "</w:tblCellMar>"
        )
    grid_xml = "".join(f'<w:gridCol w:w="{w}"/>' for w in grid)
    row = []
    for i, (content, width) in enumerate(zip(cells, grid)):
        tc_pr = f'<w:tcW w:w="{width}" w:type="dxa"/>'
        if i == 0 and first_cell_left is not None:
            tc_pr += f'<w:tcMar><w:left w:w="{first_cell_left}" w:type="dxa"/></w:tcMar>'
        row.append(f"<w:tc><w:tcPr>{tc_pr}</w:tcPr>{content}</w:tc>")
    return (
        f"<w:tbl><w:tblPr>{''.join(tbl_pr)}</w:tblPr><w:tblGrid>{grid_xml}</w:tblGrid>"
        f"<w:tr>{''.join(row)}</w:tr></w:tbl>"
    )


def level(
    ilvl: int,
    fmt: str,
    template: str,
    *,
    left: int,
    hanging: int,
    suffix: str | None = None,
    tab_stop: int | None = None,
    p_style: str | None = None,
    label: str = "",
) -> str:
    """label is the content of the level's w:rPr, the run properties of its label."""
    suff = f'<w:suff w:val="{suffix}"/>' if suffix else ""
    tabs = f'<w:tabs><w:tab w:val="num" w:pos="{tab_stop}"/></w:tabs>' if tab_stop else ""
    linked = f'<w:pStyle w:val="{p_style}"/>' if p_style else ""
    return (
        f'<w:lvl w:ilvl="{ilvl}"><w:start w:val="1"/><w:numFmt w:val="{fmt}"/>{linked}{suff}'
        f'<w:lvlText w:val="{attr(template)}"/><w:lvlJc w:val="left"/>'
        f'<w:pPr>{tabs}<w:ind w:left="{left}" w:hanging="{hanging}"/></w:pPr>'
        + (f"<w:rPr>{label}</w:rPr>" if label else "")
        + "</w:lvl>"
    )


def abstract_num(num_id: int, nsid: str, levels: list[str]) -> str:
    kind = "singleLevel" if len(levels) == 1 else "multilevel"
    return (
        f'<w:abstractNum w:abstractNumId="{num_id}"><w:nsid w:val="{nsid}"/>'
        f'<w:multiLevelType w:val="{kind}"/>{"".join(levels)}</w:abstractNum>'
    )


def num(
    num_id: int, abstract: int, start_override: int | None = None, override_level: str = ""
) -> str:
    """override_level is a w:lvl that takes the place of level 0 of the definition."""
    override = ""
    if start_override is not None or override_level:
        start = ""
        if start_override is not None:
            start = f'<w:startOverride w:val="{start_override}"/>'
        override = f'<w:lvlOverride w:ilvl="0">{start}{override_level}</w:lvlOverride>'

    return f'<w:num w:numId="{num_id}"><w:abstractNumId w:val="{abstract}"/>{override}</w:num>'


# Documents.


@dataclass(frozen=True)
class Doc:
    name: str
    purpose: str
    body: str
    mode: int = 15
    compat_flags: tuple[str, ...] = ()
    numbering: str | None = None
    # Style definitions added to styles.xml after the built-in ones (styles), or before
    # Normal, ahead of the built-in ones (styles_before_normal).
    styles: str = ""
    styles_before_normal: str = ""
    # Whether Normal is marked w:default, and the w:pPr and w:rPr of Normal.
    normal_default: bool = True
    normal_props: str = ""
    # Whether the document defaults give run properties (the fonts of run_default_fonts at
    # run_default_size), and properties added to them.
    run_defaults: bool = True
    run_defaults_extra: str = ""
    # Properties added to the document defaults' w:pPr after their w:spacing, such as a w:jc,
    # and a w:numPr for them, which goes after their w:widowControl.
    paragraph_defaults_extra: str = ""
    paragraph_defaults_list: str = ""
    # The size of the document defaults' runs, in points.
    run_default_size: float = 11
    # The attributes of the document defaults' w:rFonts.
    run_default_fonts: str = (
        'w:ascii="Calibri" w:hAnsi="Calibri" w:eastAsia="Calibri" w:cs="Calibri"'
    )
    # Whether the document has a theme part (theme_xml) and a colour mapping for it, and
    # colours of the theme other than THEME_COLORS', such as (("accent1", "4F81BD"),).
    theme: bool = False
    theme_overrides: tuple[tuple[str, str], ...] = ()
    # Entries of the colour mapping that differ from the identity, such as
    # (("t2", "accent3"),).
    color_mapping: tuple[tuple[str, str], ...] = ()
    # Values other than 1 of the compatibility settings Word writes in mode 15
    # (MODE_15_SETTINGS), such as (("enableOpenTypeFeatures", 0),); None leaves one out.
    compat_values: tuple[tuple[str, int | None], ...] = ()
    # Whether compat_values may name settings in a mode other than 15, where Word does not
    # write them (#532).
    settings_in_any_mode: bool = False
    # Header and footer parts, as (part name under word/, root element), such as
    # header_part("header1.xml", ...); sections name them through section(). With
    # even_and_odd_headers, pages of even numbers take the sections' even headers.
    headers: tuple[tuple[str, str], ...] = ()
    even_and_odd_headers: bool = False
    # What the font table says of fonts, as (name, the children of its w:font), or (name, None)
    # for a font the table leaves out; the other fonts the document names get an empty entry.
    font_entries: tuple[tuple[str, str | None], ...] = ()
    # How Word may squeeze full-width punctuation (w:characterSpacingControl).
    character_spacing: str = "doNotCompress"
    # The last section's w:sectPr, when it is not sect_pr()'s.
    last_section: str = ""
    # Pictures under word/media/, as (file name, PNG, EMF or WMF bytes); the body, a header,
    # a footer or a note names each by the relationship id media_id() gives it, and every
    # part that names one has an image relationship of that id to it (part_rels()).
    media: tuple[tuple[str, bytes], ...] = ()
    # The contents of the footnotes and the endnotes (note()), each kind numbered from id 1
    # in this order; a document with notes of either kind gets both parts, as Word writes
    # them (notes_xml()).
    footnotes: tuple[str, ...] = ()
    endnotes: tuple[str, ...] = ()
    # The children of settings.xml's w:footnotePr and w:endnotePr before the entries of the
    # separators (note_props()): the properties of the whole document.
    footnote_props: str = ""
    endnote_props: str = ""
    # The paragraphs of the footnote continuation notice, which takes the id after the last
    # footnote.
    continuation_notice: str = ""
    # The same for the endnotes: the notice takes the id after the last endnote.
    endnote_continuation_notice: str = ""
    # Whether the settings mirror the margins of facing pages (w:mirrorMargins): the left
    # margin becomes the inside one, on the right of even pages.
    mirror_margins: bool = False
    # Fonts the theme gives scripts (supplemental fonts, a:font), as (ISO 15924 script,
    # typeface), in both its major and its minor collection; and the languages of
    # w:themeFontLang (w:val, w:eastAsia, w:bidi), which select them.
    theme_scripts: tuple[tuple[str, str], ...] = ()
    theme_font_lang: tuple[str, str, str] = ("en-US", "en-US", "ar-SA")
    # The East Asian language of the document defaults' runs (w:lang w:eastAsia).
    default_east_asian_lang: str = "en-US"
    # The w:compatSetting elements as written, in place of those of mode and compat_values,
    # for a document about how Word reads their values (#243).
    compat_settings_written: str = ""
    # The font of every slot of the theme part (major and minor, Latin and complex script),
    # when not those of THEME_FONTS.
    theme_font: str = ""
    # The Latin fonts of the theme's major and minor collection, when not THEME_FONTS'.
    theme_latin_fonts: tuple[str, str] | None = None
    # The fonts the document embeds (EmbeddedFont, ECMA-376 Part 1, §17.8), each in a font
    # part of its own that the font table names; with any, settings.xml turns on
    # w:embedTrueTypeFonts.
    embedded_fonts: tuple[EmbeddedFont, ...] = ()


def line_fonts_body(fonts: list[str]) -> str:
    """One page per font with a shaded paragraph of ten lines at 11 pt and one at 12 pt."""
    body = []
    for i, font in enumerate(fonts):
        for size, fill in ((11, GREY), (12, DARK_GREY)):
            values = [f"{font} {size} pt, line {n:02d}: Hamburgefonts gjpqy" for n in range(1, 11)]
            body.append(
                para(
                    lines(values, font, size),
                    page_break_before=i > 0 and size == 11,
                    shading=fill,
                )
            )
    return "".join(body)


def line_fonts() -> Doc:
    fonts = [
        "Calibri",
        "Cambria",
        "Times New Roman",
        "Arial",
        "Courier New",
        "Verdana",
        "Georgia",
        "Segoe UI",
        "Aptos",
        "Cascadia Mono",
        "Liberation Sans",
        "Noto Sans",
    ]
    return Doc(
        "E-line-fonts",
        "Single line height per font: one page per font with a shaded paragraph of ten "
        "lines at 11 pt and one at 12 pt; Aptos, Cascadia Mono and Noto Sans set "
        "USE_TYPO_METRICS",
        line_fonts_body(fonts),
    )


def line_fonts_truetype() -> Doc:
    # Word ignored USE_TYPO_METRICS for the CFF build of Noto Sans (installed for the user)
    # and honoured it for Aptos and Cascadia Mono (TrueType outlines). The TrueType build of
    # the same Noto Sans version has the same metrics and names, so rendered with it
    # installed instead, this document tells the outline format from the installation.
    return Doc(
        "E-line-fonts-truetype",
        "Single line height as in E-line-fonts, for Noto Sans rendered with the TrueType "
        "build of Noto Sans 2.015 installed for the user instead of the CFF build (same "
        "metrics and names; USE_TYPO_METRICS set), and for Aptos (flag set, TrueType) and "
        "Liberation Sans (flag clear) as controls",
        line_fonts_body(["Noto Sans", "Aptos", "Liberation Sans"]),
    )


# Liberation Sans and Carlito have no smcp feature (Carlito has c2sc only); Noto Sans has one,
# so its rows show whether Word uses the font's small capitals or synthesises them.
SMALL_CAPS_FONTS = ["Liberation Sans", "Carlito", "Noto Sans"]
# Sizes whose 80 % falls between half-points (7.2, 8.4, 8.8, 10.4, 16.8, 57.6 pt) and on one
# (32 pt), so that the reference shows whether and how Word rounds the reduced size.
SMALL_CAPS_SIZES = [9, 10.5, 11, 13, 21, 40, 72]


def small_caps(mode: int) -> Doc:
    if mode == 12:
        setting = "no compatibilityMode setting, so Word's default, mode 12"
    else:
        setting = f"compatibility mode {mode}"
    body = []
    for font in SMALL_CAPS_FONTS:
        for size in SMALL_CAPS_SIZES:
            for label, word, toggles in (
                ("small caps", "hamburg", "<w:smallCaps/>"),
                ("capitals", "HAMBURG", ""),
                ("mixed small caps", "Hamburg", "<w:smallCaps/>"),
            ):
                body.append(
                    para(
                        run(f"{font} {size} pt, {label}:", font, 10)
                        + line_break_run()
                        + run(word, font, size, toggles)
                    )
                )
    return Doc(
        f"E-smallcaps-{mode}",
        "Small capitals: per font (Liberation Sans and Carlito, without an smcp feature, and "
        "Noto Sans, with one, rendered with its TrueType build installed as for "
        "E-line-fonts-truetype) and size (9 to 72 pt), a paragraph with 'hamburg' in small "
        "caps, one with 'HAMBURG' typed in capitals and one with 'Hamburg' in small caps; "
        "their widths and heights give the size Word reduces small capitals to; "
        f"{setting}",
        "".join(body),
        mode=mode,
    )


def italic_missing() -> Doc:
    # Issue #82: a family with Bold Italic but no Italic face. Rendered with Noto Sans
    # installed as Regular, Bold and Bold Italic only; Liberation Sans, installed complete,
    # shows each face as it is.
    body = []
    for font in ("Noto Sans", "Liberation Sans"):
        for size in (11, 20):
            for label, toggles in (
                ("regular", ""),
                ("italic", "<w:i/><w:iCs/>"),
                ("bold", "<w:b/><w:bCs/>"),
                ("bold italic", "<w:b/><w:bCs/><w:i/><w:iCs/>"),
            ):
                body.append(
                    para(run(f"{font} {size} pt {label}: Hamburgefonts gjpqy", font, size, toggles))
                )
    return Doc(
        "E-italic-missing",
        "Italic text in a family without an Italic face (issue #82): Noto Sans, rendered "
        "with only its Regular, Bold and Bold Italic faces installed, and Liberation Sans, "
        "installed complete, at 11 and 20 pt in regular, italic, bold and bold italic; one "
        "paragraph per case",
        "".join(body),
    )


def line_rule_doc(name: str, purpose: str, rule: str, values: list[float]) -> Doc:
    """Shaded test paragraphs of four lines, each between single-spaced reference lines."""

    def describe(value: float) -> str:
        if rule == "auto":
            return f"multiple {value / 240:g} lines (w:line {value:g})"
        return f"{rule} {value:g} pt"

    body = [para(run("Reference line above the first case, single line spacing."))]
    for value in values:
        label = describe(value)
        values_text = [f"{label}, line {n}: Hamburgefonts gjpqy" for n in range(1, 5)]
        body.append(para(lines(values_text), shading=GREY, space=spacing(line=(rule, value))))
        body.append(para(run(f"Reference line after {label}.")))
    mixed_value = values[len(values) // 2]
    mixed = (
        run(f"{describe(mixed_value)} with a ")
        + run("28 pt", size=28)
        + run(" run, line 1")
        + lines(["", "line 2: Hamburgefonts gjpqy", "line 3: Hamburgefonts gjpqy"])
    )
    body.append(para(mixed, shading=GREY, space=spacing(line=(rule, mixed_value))))
    body.append(para(run("Reference line after the mixed case.")))
    return Doc(name, purpose, "".join(body))


def line_exact() -> Doc:
    return line_rule_doc(
        "E-line-exact",
        "Exact line spacing (8, 12, 20, 30 pt) in Calibri 11: where the baseline sits in "
        "the line box and whether glyphs are clipped; one case mixes in a 28 pt run",
        "exact",
        [8, 12, 20, 30],
    )


def line_at_least() -> Doc:
    return line_rule_doc(
        "E-line-at-least",
        "At-least line spacing (6, 12, 14, 20, 30 pt) in Calibri 11: when the minimum "
        "applies and where the extra space goes; one case mixes in a 28 pt run",
        "atLeast",
        [6, 12, 14, 20, 30],
    )


def line_multiple() -> Doc:
    return line_rule_doc(
        "E-line-multiple",
        "Multiple line spacing (0.5 to 3 lines, including 1.08 and 1.15) in Calibri 11: "
        "line height and baseline position; one case mixes in a 28 pt run",
        "auto",
        [120, 200, 240, 259, 276, 360, 480, 720],
    )


def advance_rounding(mode: int) -> Doc:
    body = []
    for font in ("Calibri", "Times New Roman"):
        for size in (10, 10.5, 11, 12):
            for char, count in (("i", 100), (".", 100), ("m", 30), ("0", 50)):
                label = f" {font} {size:g} pt, {count} x '{char}'"
                body.append(para(run(char * count, font, size) + run(label, "Calibri", 8)))
    if mode == 12:
        setting = "no compatibilityMode setting, so Word's default, mode 12"
    else:
        setting = f"compatibility mode {mode}"
    return Doc(
        f"E-advance-rounding-{mode}",
        "Glyph advance rounding: lines of 100 'i', 100 '.', 30 'm' and 50 '0' in Calibri "
        f"and Times New Roman at 10, 10.5, 11 and 12 pt; {setting}",
        "".join(body),
        mode=mode,
    )


def space_before_top(mode: int = 15) -> Doc:
    exact = ("exact", 20)

    def case(label: str, before: float = 24, **props) -> str:
        return para(run(label), shading=GREY, space=spacing(before=before, line=exact), **props)

    def case_in_table(label: str) -> str:
        return table([case(label)], [TEXT_W])

    # Cases 2, 6 and 7 rely on mode 15 keeping the paragraph mark that follows a page break
    # on the page of the break; in earlier modes (w:splitPgBreakAndParaMark) an empty
    # paragraph may start the next page, which their labels say in those modes. Those
    # documents also hold sections that start on an odd and on an even page (#616).
    older = mode != 15
    mark = " (in this mode the paragraph mark after the break may start this page)" if older else ""
    filler = [f"Filler line {n}" for n in range(1, 34)]
    body = [
        case("Case 1: first paragraph of the document, space before 24 pt"),
        para(page_break_run()),
        case("Case 2: after a paragraph that holds only a page break" + mark),
        case("Case 3: page break before, space before 24 pt", page_break_before=True),
        case("Control: page break before, space before 0", before=0, page_break_before=True),
        # 33 lines of 20 pt leave 17.9 pt of the body: case 4 cannot fit and flows.
        para(lines(filler), widow_control=False, space=spacing(line=exact)),
        case("Case 4: flowed to a new page; the last paragraph of section 1", sect=sect_pr()),
        case("Case 5: first paragraph of section 2, which starts on a new page"),
        para(run("A paragraph with text that ends in a page break.") + page_break_run()),
        case("Case 6: after a page break that ends a paragraph with text" + mark),
        para(page_break_run()),
        case_in_table("Case 7: first paragraph of a table cell at the top of a page" + mark),
        para(run("Reference paragraph between the two tables, single line spacing.")),
        case_in_table("Case 8: first paragraph of a table cell in the middle of a page"),
    ]
    last = ""
    if older:
        body += [
            para(run("The last paragraph of section 2."), sect=sect_pr()),
            case("Case 9: first paragraph of section 3, which starts on an odd page "
                 "(w:type oddPage)"),
            para(run("The last paragraph of section 3."), sect=section(kind="oddPage")),
            case("Case 10: first paragraph of section 4, which starts on an even page "
                 "(w:type evenPage)"),
        ]
        last = section(kind="evenPage")
    body.append(para(run("End of the document.")))
    suffix = "" if mode == 15 else f"-{mode}"
    sections = ("; sections that start on an odd and on an even page; in compatibility mode "
                f"{mode}") if older else ""
    return Doc(
        f"E-space-before-top{suffix}",
        "Space before (24 pt) of a paragraph at the top of a page: document start, after "
        "page breaks, page break before, flowed, section start, in table cells; shaded "
        f"20 pt exact lines mark the paragraph boxes{sections}",
        "".join(body),
        mode=mode,
        last_section=last,
    )


def autospacing(no_html: bool) -> Doc:
    exact = ("exact", 20)

    def p(label: str, fill: str, size: float | None = None, **space) -> str:
        return para(run(label, size=size), shading=fill, space=spacing(line=exact, **space))

    def plain(fill: str) -> str:
        return p("Plain paragraph, no spacing", fill, before=0, after=0)

    body = [
        plain(GREY),
        p("Auto spacing before and after", DARK_GREY, before_auto=True, after_auto=True),
        plain(GREY),
        p("Auto spacing before only", DARK_GREY, before_auto=True, after=0),
        plain(GREY),
        p("Auto spacing after only", DARK_GREY, before=0, after_auto=True),
        plain(GREY),
        p("Two paragraphs in a row, auto before and after: first", DARK_GREY,
          before_auto=True, after_auto=True),
        p("Two paragraphs in a row, auto before and after: second", GREY,
          before_auto=True, after_auto=True),
        plain(DARK_GREY),
        p("Auto spacing before and after, with explicit before 24 and after 24 as well",
          GREY, before=24, after=24, before_auto=True, after_auto=True),
        plain(DARK_GREY),
        p("Auto spacing before and after in 20 pt text", GREY, size=20,
          before_auto=True, after_auto=True),
        plain(DARK_GREY),
    ]
    flags = ("doNotUseHTMLParagraphAutoSpacing",) if no_html else ()
    variant = "with" if no_html else "without"
    return Doc(
        "E-autospacing-nohtml" if no_html else "E-autospacing",
        "Automatic paragraph spacing (beforeAutospacing, afterAutospacing) "
        f"{variant} the compat flag doNotUseHTMLParagraphAutoSpacing; shaded 20 pt "
        "exact lines mark the paragraph boxes",
        "".join(body),
        compat_flags=flags,
    )


def table_indent(mode: int) -> Doc:
    grid = [2000, 3000]

    def cells() -> list[str]:
        return [para(run("Cell text")), para(run("Second cell"))]

    cases = [
        ("Table A: tblInd 0, cell margins 108 twips", {}),
        ("Table B: tblInd 720 twips", {"ind": 720}),
        ("Table C: tblInd 0, cell margins 0", {"margins": (0, 0)}),
        ("Table D: tblInd 0, cell margins 360 twips", {"margins": (360, 360)}),
        ("Table E: no tblInd, so the table style's 0 applies", {"ind": None}),
        ("Table F: tblInd -360 twips", {"ind": -360}),
        ("Table G: centred, tblInd 720 twips", {"ind": 720, "jc": "center"}),
        ("Table H: tblInd 0, first cell's own left margin 360 twips", {"first_cell_left": 360}),
    ]
    body = [para(run("Reference paragraph: it starts at the left margin."))]
    for caption, options in cases:
        body.append(para(run(caption), space=spacing(before=12)))
        body.append(table(cells(), grid, **options))
    body.append(para(run("End of the document."), space=spacing(before=12)))
    return Doc(
        f"E-table-indent-{mode}",
        "Horizontal position of table borders and cell text against tblInd, cell margins "
        f"and alignment, in compatibility mode {mode}",
        "".join(body),
        mode=mode,
    )


def list_shared_abstract() -> Doc:
    numbering = (
        abstract_num(
            0,
            "5C3A0001",
            [
                level(0, "decimal", "%1.", left=720, hanging=360),
                level(1, "decimal", "%1.%2.", left=1440, hanging=720),
            ],
        )
        + abstract_num(1, "5C3A0002", [level(0, "lowerLetter", "%1)", left=720, hanging=360)])
        + num(1, 0)
        + num(2, 0)
        + num(3, 0, start_override=1)
        + num(4, 1)
        + num(5, 0, start_override=10)
    )
    items = [
        (1, 0, "num 1, level 0, first item"),
        (1, 1, "num 1, level 1"),
        (1, 0, "num 1, level 0"),
        (2, 0, "num 2 (same abstract definition as num 1), level 0"),
        (2, 1, "num 2, level 1"),
        (1, 0, "num 1, level 0, after num 2"),
        (4, 0, "num 4 (another abstract definition), level 0"),
        (1, 0, "num 1, level 0, after num 4"),
        (3, 0, "num 3 (same abstract, startOverride 1), level 0"),
        (3, 0, "num 3, level 0"),
        (1, 0, "num 1, level 0, after num 3"),
        (5, 0, "num 5 (same abstract, startOverride 10), level 0"),
        (1, 1, "num 1, level 1, after num 5"),
        (2, 0, "num 2, level 0, last item"),
    ]
    body = "".join(para(run(label), list_item=(num_id, ilvl)) for num_id, ilvl, label in items)
    return Doc(
        "E-list-shared-abstract",
        "List numbering across w:num instances that share one w:abstractNum, with and "
        "without startOverride, interleaved with a list of another abstract definition",
        body,
        numbering=numbering,
    )


def tab_hanging(no_indent_tab: bool, mode: int = 15) -> Doc:
    hanging = {"left": 1000, "hanging": 1000}

    def single(abstract: int, nsid: str, template: str, suffix: str, stop: int = 0) -> str:
        lvl = level(0, "decimal", template, **hanging, suffix=suffix, tab_stop=stop or None)
        return abstract_num(abstract, nsid, [lvl])

    numbering = (
        single(0, "5C3A0011", "%1.", "tab")
        + single(1, "5C3A0012", "%1.", "tab", stop=1440)
        + single(2, "5C3A0013", "%1.", "space")
        + single(3, "5C3A0014", "Paragraph %1:", "tab")
        + num(1, 0)
        + num(2, 1)
        + num(3, 2)
        + num(4, 3)
    )
    rest = (
        " The text after the tab shows where the tab ended, and the wrapped second line "
        "shows where the hanging indent puts the text of the following lines."
    )

    def typed(case: str, label: str, **props) -> str:
        return para(run(label) + tab() + run(case + rest), **props)

    def listed(case: str, num_id: int) -> str:
        return para(run(case + rest), list_item=(num_id, 0))

    body = [
        typed("Case A: typed label, hanging indent 50 pt, no custom tab stops.", "1.1",
              ind=hanging),
        listed("Case B: list label, level indent left 50 pt, hanging 50 pt, tab suffix.", 1),
        typed("Case C: typed label wider than the 50 pt hanging indent.", "Clause 12.3.4",
              ind=hanging),
        typed("Case D: typed label, hanging indent 50 pt, custom tab stop at 75 pt.", "1.1",
              ind=hanging, tabs=[("left", 1500)]),
        typed("Case E: typed label, first-line indent 25 pt, no hanging indent.", "1.1",
              ind={"left": 0, "firstLine": 500}),
        typed("Case F: typed label, left indent 100 pt, hanging 50 pt.", "1.1",
              ind={"left": 2000, "hanging": 1000}),
        listed("Case G: list label with a level tab stop of type num at 72 pt.", 2),
        listed("Case H: list label with a space suffix.", 3),
        listed("Case I: list label wider than the 50 pt hanging indent.", 4),
    ]
    flags = ("doNotUseIndentAsNumberingTabStop",) if no_indent_tab else ()
    variant = "with" if no_indent_tab else "without"
    name = "E-tab-hanging-noindenttab" if no_indent_tab else "E-tab-hanging"
    # Word 16 drops the flag from a document in mode 15 when it saves it and renders as if
    # it were absent (the references of #13). In mode 14 it keeps the flag and applies it
    # (#18, references of #50): the re-saved E-tab-hanging-noindenttab-14 still has it, and
    # the text after the list label starts at 108.02 pt in case B and at 144.02 pt in case G
    # (36 pt and 72 pt past the margin), where E-tab-hanging-14 has it at 122.06 pt in both.
    # Each x is from the left page edge, the margin at 72.02 pt, in
    # tests/corpus/reference/word-rules/E-tab-hanging-noindenttab-14/geometry.json.
    where = ""
    if mode != 15:
        name += f"-{mode}"
        where = f", in compatibility mode {mode}"
    return Doc(
        name,
        "Where a tab after a label goes when the paragraph has a hanging indent, for typed "
        f"labels and list labels, {variant} the compat flag doNotUseIndentAsNumberingTabStop "
        f"(default tab stops every 36 pt){where}",
        "".join(body),
        compat_flags=flags,
        numbering=numbering,
        mode=mode,
    )


# Styles and themes: what Word does where the style hierarchy, theme fonts and theme
# colours meet, which ECMA-376 §17.7 and [MS-OI29500] §17.7 describe differently.


def style(kind: str, style_id: str, rpr_xml: str, based_on: str | None = None) -> str:
    base = f'<w:basedOn w:val="{based_on}"/>' if based_on else ""
    rpr = f"<w:rPr>{rpr_xml}</w:rPr>" if rpr_xml else ""
    return (
        f'<w:style w:type="{kind}" w:customStyle="1" w:styleId="{style_id}">'
        f'<w:name w:val="{style_id}"/>{base}{rpr}</w:style>'
    )


def styled_para(label: str, p_style: str | None, r_style: str | None, direct: str) -> str:
    """A paragraph of one run whose text names its case."""
    ppr_xml = f'<w:pPr><w:pStyle w:val="{p_style}"/></w:pPr>' if p_style else ""
    rpr_parts = (f'<w:rStyle w:val="{r_style}"/>' if r_style else "") + direct
    rpr_xml = f"<w:rPr>{rpr_parts}</w:rPr>" if rpr_parts else ""
    return f"<w:p>{ppr_xml}<w:r>{rpr_xml}{text(label)}</w:r></w:p>"


TOGGLE_STYLES = "".join(
    [
        style("paragraph", "ParaBold", "<w:b/>", "Normal"),
        style("paragraph", "ParaBoldAgain", "<w:b/>", "ParaBold"),
        style("paragraph", "ParaBoldOff", '<w:b w:val="0"/>', "ParaBold"),
        # Inherit bold on or off without a w:b of their own (ECMA-376 §17.7.3,
        # MS-OI29500 §17.7.3(a) and (c)): with bold in the document defaults, the ones that
        # inherit off tell whether Word counts the levels of a basedOn chain one by one.
        style("paragraph", "ParaBoldInherit", "", "ParaBold"),
        style("paragraph", "ParaBoldOffInherit", "", "ParaBoldOff"),
        style("character", "CharBold", "<w:b/>"),
        style("character", "CharBoldAgain", "<w:b/>", "CharBold"),
        style("character", "CharBoldOff", '<w:b w:val="0"/>', "CharBold"),
        style("character", "CharBoldInherit", "", "CharBold"),
        style("character", "CharBoldOffInherit", "", "CharBoldOff"),
    ]
)

# (paragraph style, character style, direct run properties) of each toggle case.
TOGGLE_CASES = [
    (None, None, ""),
    ("ParaBold", None, ""),
    ("ParaBoldAgain", None, ""),
    ("ParaBoldOff", None, ""),
    (None, "CharBold", ""),
    (None, "CharBoldAgain", ""),
    (None, "CharBoldOff", ""),
    ("ParaBold", "CharBold", ""),
    ("ParaBold", "CharBoldAgain", ""),
    ("ParaBold", "CharBoldOff", ""),
    ("ParaBold", "CharBold", "<w:b/>"),
    ("ParaBold", "CharBold", '<w:b w:val="0"/>'),
    ("ParaBold", None, '<w:b w:val="0"/>'),
    (None, None, "<w:b/>"),
    (None, "CharBold", '<w:b w:val="0"/>'),
    ("ParaBoldInherit", None, ""),
    (None, "CharBoldInherit", ""),
    ("ParaBold", "CharBoldInherit", ""),
    ("ParaBoldOffInherit", None, ""),
    (None, "CharBoldOffInherit", ""),
]


def style_toggles(defaults_bold: bool) -> Doc:
    body = []
    for n, (p_style, r_style, direct) in enumerate(TOGGLE_CASES, 1):
        named = {"<w:b/>": "b on", '<w:b w:val="0"/>': "b off", "": "none"}[direct]
        label = (
            f"Case {n:02d}: paragraph style {p_style or 'Normal'}, character style "
            f"{r_style or 'none'}, direct {named}"
        )
        body.append(styled_para(label, p_style, r_style, direct))
    suffix = "-defaults" if defaults_bold else ""
    where = "with" if defaults_bold else "without"
    return Doc(
        f"E-style-toggles{suffix}",
        "Bold as a toggle property across the style hierarchy, " + where + " bold in the "
        "document defaults: paragraph styles and character styles based on bold ones that "
        "set it on or off or inherit it, with and without direct formatting; one case per "
        "paragraph",
        "".join(body),
        styles=TOGGLE_STYLES,
        run_defaults_extra="<w:b/>" if defaults_bold else "",
    )


def defaults_empty() -> Doc:
    sized = style("paragraph", "ParaSized", '<w:sz w:val="28"/><w:szCs w:val="28"/>', "Normal")
    named = style(
        "paragraph",
        "ParaNamed",
        '<w:rFonts w:ascii="Arial" w:hAnsi="Arial" w:eastAsia="Arial" w:cs="Arial"/>',
        "Normal",
    )
    body = "".join(
        [
            styled_para("Case 01: no font or size anywhere in the hierarchy", None, None, ""),
            styled_para(
                "Case 02: a paragraph style gives only the size, 14 pt", "ParaSized", None, ""
            ),
            styled_para(
                "Case 03: a paragraph style gives only the font, Arial", "ParaNamed", None, ""
            ),
        ]
    )
    return Doc(
        "E-defaults-empty",
        "The font and size Word applies when neither the document defaults nor any style "
        "gives them, alone and with a style that gives only one of the two",
        body,
        styles=sized + named,
        run_defaults=False,
    )


# The colours of the theme of these documents, chosen to be told apart in a render.
THEME_COLORS = {
    "dk1": '<a:sysClr val="windowText" lastClr="000000"/>',
    "lt1": '<a:sysClr val="window" lastClr="FFFFFF"/>',
    "dk2": '<a:srgbClr val="223344"/>',
    "lt2": '<a:srgbClr val="EEDDCC"/>',
    "accent1": '<a:srgbClr val="336699"/>',
    "accent2": '<a:srgbClr val="CC6633"/>',
    "accent3": '<a:srgbClr val="669933"/>',
    "accent4": '<a:srgbClr val="993366"/>',
    "accent5": '<a:srgbClr val="339999"/>',
    "accent6": '<a:srgbClr val="996633"/>',
    "hlink": '<a:srgbClr val="0066CC"/>',
    "folHlink": '<a:srgbClr val="663399"/>',
}
THEME_FONTS = {"major": "Georgia", "minor": "Verdana", "cs": "Tahoma",
               # No East Asian font, as in Word's default theme (theme_xml writes it empty).
               "ea": ""}
# The theme font each ST_Theme value of these documents stands for.
THEME_SLOTS = {
    "majorAscii": "major",
    "majorHAnsi": "major",
    "minorAscii": "minor",
    "minorHAnsi": "minor",
    "majorBidi": "cs",
    "minorBidi": "cs",
    "majorEastAsia": "ea",
    "minorEastAsia": "ea",
}


def theme_colors() -> Doc:
    cases = [
        ("accent1", "000000", None, None),
        ("accent1", "000000", "99", None),
        ("accent1", "000000", None, "BF"),
        ("accent1", "000000", "99", "BF"),
        ("accent2", "000000", "33", None),
        ("accent2", "000000", None, "80"),
        ("text1", "FF0000", None, None),
        ("text2", "FF0000", None, None),
        ("background2", "FF0000", None, "80"),
        ("dark2", "FF0000", None, None),
        ("hyperlink", "FF0000", None, None),
        ("followedHyperlink", "FF0000", "66", None),
    ]
    body = []
    for n, (theme, value, tint, shade) in enumerate(cases, 1):
        extra = (f' w:themeTint="{tint}"' if tint else "") + (
            f' w:themeShade="{shade}"' if shade else ""
        )
        label = (
            f"Case {n:02d}: themeColor {theme}, val {value}, tint {tint or 'none'}, "
            f"shade {shade or 'none'}"
        )
        direct = f'<w:color w:val="{value}" w:themeColor="{theme}"{extra}/>'
        body.append(styled_para(label, None, None, direct))
    return Doc(
        "E-theme-colors",
        "Theme colours of runs as Word resolves them: through a colour mapping that maps "
        "text 2 and background 2 to accents 3 and 4, with themeTint and themeShade alone "
        "and together, against a w:val that disagrees",
        "".join(body),
        theme=True,
        # Not the identity, so that the render tells a colour resolved through the
        # mapping from one resolved by its name.
        color_mapping=(("bg2", "accent4"), ("t2", "accent3")),
    )


def theme_fonts() -> Doc:
    def fonts(attrs: str) -> str:
        return f"<w:rFonts {attrs}/>"

    major = 'w:asciiTheme="majorHAnsi" w:hAnsiTheme="majorHAnsi"'
    minor = 'w:asciiTheme="minorHAnsi" w:hAnsiTheme="minorHAnsi"'
    arial = 'w:ascii="Arial" w:hAnsi="Arial"'
    styles = "".join(
        [
            style("paragraph", "ParaMajor", fonts(major), "Normal"),
            style("paragraph", "ParaArial", fonts(arial), "Normal"),
            style("paragraph", "ParaBoth", fonts(f"{arial} {major}"), "Normal"),
            style("character", "CharMinor", fonts(minor)),
        ]
    )
    courier = fonts('w:ascii="Courier New" w:hAnsi="Courier New"')
    cases = [
        ("the document defaults' theme font, minorHAnsi", None, None, ""),
        ("a paragraph style's theme font, majorHAnsi", "ParaMajor", None, ""),
        ("a paragraph style's font, Arial", "ParaArial", None, ""),
        ("a font, then a character style's theme font", "ParaArial", "CharMinor", ""),
        ("a theme font, then a direct font, Courier New", "ParaMajor", None, courier),
        ("a font and a theme font in one w:rFonts", "ParaBoth", None, ""),
    ]
    body = "".join(
        styled_para(f"Case {n:02d}: {label}", p_style, r_style, direct)
        for n, (label, p_style, r_style, direct) in enumerate(cases, 1)
    )
    return Doc(
        "E-theme-fonts",
        "Theme fonts across the style hierarchy: whether a font or a theme font written at a "
        "later level replaces the other, and which wins when one w:rFonts gives both",
        body,
        styles=styles,
        # Calibri stays for East Asian and complex script text.
        run_default_fonts=f'{minor} w:eastAsia="Calibri" w:cs="Calibri"',
        theme=True,
    )


# Paragraph formatting across the style hierarchy: what ECMA-376 §17.3.1 and §17.9 leave
# open or [MS-OI29500] describes only in prose.


def para_style(style_id: str, ppr_xml: str, *, default: bool = False) -> str:
    """A paragraph style with these paragraph properties (the children of w:pPr)."""
    flag = ' w:default="1"' if default else ""
    return (
        f'<w:style w:type="paragraph"{flag} w:customStyle="1" w:styleId="{style_id}">'
        f'<w:name w:val="{style_id}"/><w:basedOn w:val="Normal"/>'
        f"<w:pPr>{ppr_xml}</w:pPr></w:style>"
    )


def list_level_inherit() -> Doc:
    def levels(fmt: str, templates: list[str], linked: str | None = None) -> list[str]:
        return [
            level(
                ilvl,
                fmt,
                template,
                left=720 * (ilvl + 1),
                hanging=360,
                p_style=linked if ilvl == 2 else None,
            )
            for ilvl, template in enumerate(templates)
        ]

    numbering = (
        abstract_num(0, "5C3A0021", levels("decimal", ["%1.", "%1.%2.", "%1.%2.%3."]))
        + abstract_num(1, "5C3A0022", levels("lowerLetter", ["%1)", "(%2)", "[%3]"], "Linked"))
        + num(1, 0)
        + num(2, 1)
    )
    styles = "".join(
        [
            para_style(
                "StyleLevel1", '<w:numPr><w:ilvl w:val="1"/><w:numId w:val="1"/></w:numPr>'
            ),
            para_style("StyleNoLevel", '<w:numPr><w:numId w:val="1"/></w:numPr>'),
            # Level 2 of definition 1 names this style; its own w:ilvl says 0. ECMA-376
            # §17.3.1.19 takes the level from w:pStyle, MS-OI29500 §17.3.1.19(a) says Word
            # does not ignore the w:ilvl.
            para_style("Linked", '<w:numPr><w:ilvl w:val="0"/><w:numId w:val="2"/></w:numPr>'),
        ]
    )
    cases = [
        ("StyleLevel1", None, "the style gives instance 1 and level 1"),
        ("StyleLevel1", '<w:numId w:val="1"/>', "the style gives level 1; direct numId 1, no ilvl"),
        (
            "StyleLevel1",
            '<w:ilvl w:val="2"/>',
            "the style gives instance 1; direct ilvl 2, no numId",
        ),
        ("Linked", None, "the style gives instance 2 and level 0; level 2 names the style"),
        ("StyleNoLevel", None, "the style gives instance 1 and no level"),
        (None, '<w:numId w:val="1"/>', "no style; direct numId 1, no ilvl"),
        ("StyleLevel1", '<w:numId w:val="0"/>', "the style gives instance 1; direct numId 0"),
        (
            "StyleLevel1",
            '<w:numId w:val="2"/>',
            "the style gives instance 1 and level 1; direct numId 2, no ilvl",
        ),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), p_style=style, num_pr=direct)
        for n, (style, direct, label) in enumerate(cases, 1)
    )
    return Doc(
        "E-list-level-inherit",
        "Which list level a paragraph takes when its style and its direct formatting each "
        "give part of w:numPr, also with another instance, when a level's w:pStyle names the "
        "style, and when direct formatting gives instance 0",
        body,
        numbering=numbering,
        styles=styles,
    )


def paragraph_units() -> Doc:
    styles = "".join(
        [
            para_style("CharsIndent", '<w:ind w:leftChars="200"/>'),
            para_style("LinesBefore", '<w:spacing w:beforeLines="100"/>'),
        ]
    )

    def case(n: int, label: str, style: str | None, **props) -> str:
        return para(run(f"Case {n:02d}: {label}"), p_style=style, shading=GREY, **props)

    body = "".join(
        [
            case(1, "a style indents 2 characters (leftChars 200)", "CharsIndent"),
            case(2, "the same style; direct left indent 72 pt", "CharsIndent",
                 ind={"left": 1440}),
            case(3, "the same style; direct leftChars 0 and left indent 72 pt", "CharsIndent",
                 ind={"leftChars": 0, "left": 1440}),
            case(4, "no style; one w:ind gives left 50 pt and leftChars 300", None,
                 ind={"left": 1000, "leftChars": 300}),
            case(5, "a style gives 1 line before (beforeLines 100)", "LinesBefore"),
            case(6, "the same style; direct 24 pt before", "LinesBefore",
                 space=spacing(before=24)),
            case(7, "the same style; direct beforeLines 0 and 24 pt before", "LinesBefore",
                 space=spacing(before=24, before_lines=0)),
            case(8, "no style; one w:spacing gives 24 pt and beforeLines 50", None,
                 space=spacing(before=24, before_lines=50)),
        ]
    )
    return Doc(
        "E-paragraph-units",
        "Indents in character units and space before in line units against points, at one "
        "level and across the style hierarchy, and what a value of 0 in those units does",
        body,
        styles=styles,
    )


def default_paragraph_style() -> Doc:
    # Normal is not marked w:default, so that Word's choice tells the first default
    # style, the last one and the style named Normal apart.
    first = para_style(
        "FirstDefault",
        '<w:spacing w:after="240"/><w:jc w:val="right"/>',
        default=True,
    )
    last = para_style(
        "LastDefault",
        '<w:spacing w:after="480"/><w:jc w:val="center"/>',
        default=True,
    )
    body = "".join(
        [
            para(run("Case 01: a paragraph that names no style")),
            para(run("Case 02: a paragraph that names Normal"), p_style="Normal"),
            para(run("Case 03: a paragraph that names FirstDefault"), p_style="FirstDefault"),
            para(run("Case 04: a paragraph that names LastDefault"), p_style="LastDefault"),
            para(run("Case 05: a paragraph that names no style, after the others")),
        ]
    )
    return Doc(
        "E-default-paragraph-style",
        "Which style a paragraph without w:pStyle takes when two paragraph styles are marked "
        "w:default and Normal is not: FirstDefault (right-aligned, 12 pt after), written "
        "before Normal, LastDefault (centred, 24 pt after), written last, or Normal "
        "(left-aligned, no space after)",
        body,
        styles=last,
        styles_before_normal=first,
        normal_default=False,
    )


# Run properties of list labels (#162). Each case is a list of its own, so every label
# reads "1.", and every difference in formatting the label might take is visible: the
# label's word box in geometry.json shows whether it took a size of 20 pt (where only the
# label could take it, the line grows taller too), the rest shows in the rasters.
BOLD = "<w:b/><w:bCs/>"
NOT_BOLD = '<w:b w:val="0"/><w:bCs w:val="0"/>'
ITALIC = "<w:i/><w:iCs/>"
NOT_ITALIC = '<w:i w:val="0"/><w:iCs w:val="0"/>'
SIZE_20 = '<w:sz w:val="40"/><w:szCs w:val="40"/>'


def label_level(label: str = "", p_style: str | None = None) -> str:
    return level(0, "decimal", "%1.", left=720, hanging=360, p_style=p_style, label=label)


def label_lists(cases: list[tuple[str, dict, str, str]]) -> tuple[str, str]:
    """The numbering part and the body: per case its label, its paragraph properties
    (without the list), its definition's level 0 and the override level of its instance
    ("" for none)."""
    definitions, instances, body = [], [], []
    for n, (label, props, definition, override) in enumerate(cases, 1):
        definitions.append(abstract_num(n - 1, f"5C3A01{n:02X}", [definition]))
        instances.append(num(n, n - 1, override_level=override))
        body.append(para(run(f"Case {n:02d}: {label}"), list_item=(n, 0), **props))
    return "".join(definitions) + "".join(instances), "".join(body)


def linked_style(style_id: str, instance: int, rpr_xml: str) -> str:
    """A paragraph style that names a list instance back (w:numPr), as Word writes the style
    a list level links to with its w:pStyle."""
    return (
        f'<w:style w:type="paragraph" w:customStyle="1" w:styleId="{style_id}">'
        f'<w:name w:val="{style_id}"/><w:basedOn w:val="Normal"/>'
        f'<w:pPr><w:numPr><w:numId w:val="{instance}"/></w:numPr></w:pPr>'
        f"<w:rPr>{rpr_xml}</w:rPr></w:style>"
    )


def list_label_format() -> Doc:
    red_20 = '<w:color w:val="FF0000"/>' + SIZE_20
    styles = "".join(
        [
            style("paragraph", "BoldStyle", BOLD, based_on="Normal"),
            style("character", "MarkCharStyle", SIZE_20 + '<w:u w:val="single"/>'),
            # Case 06's level links to it, and it names case 06's instance back.
            linked_style("LabelParaStyle", 6, red_20),
            # Case 08's level links to it, but it names no instance.
            style("paragraph", "LabelParaOneWay", red_20, based_on="Normal"),
        ]
    )
    cases = [
        ("mark italic; level not italic", {"mark": ITALIC}, label_level(NOT_ITALIC), ""),
        ("style BoldStyle (bold); level not bold", {"p_style": "BoldStyle"},
         label_level(NOT_BOLD), ""),
        ("style BoldStyle (bold); level bold", {"p_style": "BoldStyle"}, label_level(BOLD), ""),
        ("definition's level bold, 20 pt; override level italic", {},
         label_level(BOLD + SIZE_20), label_level(ITALIC)),
        ("mark style MarkCharStyle (20 pt, underlined)",
         {"mark": '<w:rStyle w:val="MarkCharStyle"/>'}, label_level(), ""),
        ("level style LabelParaStyle (red, 20 pt), linked both ways", {},
         label_level(p_style="LabelParaStyle"), ""),
        ("mark bold; level 20 pt", {"mark": BOLD}, label_level(SIZE_20), ""),
        ("level style LabelParaOneWay (red, 20 pt), linked one way", {},
         label_level(p_style="LabelParaOneWay"), ""),
    ]
    numbering, body = label_lists(cases)
    return Doc(
        "E-list-label-format",
        "The run properties of a list label: the paragraph mark's, its character style's and "
        "its paragraph style's under a level's own, whether a level's on/off values set or "
        "toggle, an override level's against its definition's, and a level's linked style",
        body,
        numbering=numbering,
        styles=styles,
    )


def list_label_rstyle() -> Doc:
    # MS-OI29500 §17.9.24(a): Word does not allow w:rStyle and w:highlight in a level's run
    # properties. A document of their own, so that a file Word refuses costs no other case.
    styles = style("character", "LabelCharStyle", SIZE_20)
    cases = [
        ("level character style LabelCharStyle (20 pt)", {},
         label_level('<w:rStyle w:val="LabelCharStyle"/>'), ""),
        ("level highlight yellow", {}, label_level('<w:highlight w:val="yellow"/>'), ""),
    ]
    numbering, body = label_lists(cases)
    return Doc(
        "E-list-label-rstyle",
        "Whether Word opens a list level whose run properties name a character style or a "
        "highlight, which MS-OI29500 says it does not allow, and whether the label shows them",
        body,
        numbering=numbering,
        styles=styles,
    )


# OpenType features (#184): ligatures and kerning against enableOpenTypeFeatures.
OPEN_TYPE_TEXT = "office affine fluffy AVATAR Type"
LIGATURES = '<w14:ligatures w14:val="standard"/>'
KERNING = '<w:kern w:val="2"/>'
OPEN_TYPE_CASES = [
    ("plain", ""),
    ("standard ligatures", LIGATURES),
    ("kerning from 1 pt", KERNING),
    ("standard ligatures and kerning from 1 pt", KERNING + LIGATURES),
]


def open_type(name: str, mode: int, setting: int | None) -> Doc:
    said = {1: "on", 0: "off", None: "not written"}[setting]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), space=spacing(after=6))
        + para(
            # Word 2010's w14 run properties follow every w: one, as Word writes them.
            f"<w:r>{f'<w:rPr>{props}</w:rPr>' if props else ''}{text(OPEN_TYPE_TEXT)}</w:r>",
            space=spacing(after=12),
        )
        for n, (label, props) in enumerate(OPEN_TYPE_CASES, 1)
    )
    return Doc(
        name,
        f"Ligatures (w14:ligatures) and kerning (w:kern) in Calibri 11 pt, in compatibility "
        f"mode {mode} with the setting enableOpenTypeFeatures {said}: the rasters show the "
        "ligatures, the word boxes the kerning of AVATAR",
        body,
        mode=mode,
        compat_values=(("enableOpenTypeFeatures", setting),) if mode == 15 else (),
    )


def default_paragraph_style_after_normal() -> Doc:
    # E-default-paragraph-style showed that of two default styles, neither of them Normal,
    # Word takes the last. Here Normal is marked default and is not the last (#150).
    later = para_style(
        "LaterDefault",
        '<w:spacing w:after="480"/><w:jc w:val="center"/>',
        default=True,
    )
    body = "".join(
        [
            para(run("Case 01: a paragraph that names no style")),
            para(run("Case 02: a paragraph that names Normal"), p_style="Normal"),
            para(run("Case 03: a paragraph that names LaterDefault"), p_style="LaterDefault"),
            para(run("Case 04: a paragraph that names no style, after the others")),
        ]
    )
    return Doc(
        "E-default-paragraph-style-after-normal",
        "Which style a paragraph without w:pStyle takes when Normal (left-aligned, no space "
        "after) is marked w:default and LaterDefault (centred, 24 pt after), written after it, "
        "is marked w:default too",
        body,
        styles=later,
    )


# Table styles (#172). Each conditional format of a table style gives its cells a text
# colour of its own and a grey of its own: formatting.json records the colour of every
# cell paragraph's first character, so it names the format that won in each cell, and the
# rasters show the greys.
CONDITIONS = [
    # (w:type of w:tblStylePr, text colour, cell fill), in the order of ST_TblStyleOverrideType
    ("firstRow", "C00000", "F2F2F2"),
    ("lastRow", "00B050", "E6E6E6"),
    ("firstCol", "0070C0", "D9D9D9"),
    ("lastCol", "7030A0", "CCCCCC"),
    ("band1Vert", "FFC000", "BFBFBF"),
    ("band2Vert", "00B0F0", "B3B3B3"),
    ("band1Horz", "FF0000", "A6A6A6"),
    ("band2Horz", "92D050", "999999"),
    ("neCell", "002060", "8C8C8C"),
    ("nwCell", "833C0B", "808080"),
    ("seCell", "375623", "737373"),
    ("swCell", "C55A11", "666666"),
]
ROW_BANDS = [c for c in CONDITIONS if c[0] in ("band1Horz", "band2Horz")]
COL_BANDS = [c for c in CONDITIONS if c[0] in ("band1Vert", "band2Vert")]


def look(first_row: int, last_row: int, first_col: int, last_col: int, rows: int, cols: int):
    """The attributes of w:tblLook; rows and cols say whether row and column bands are on."""
    return (
        f'w:firstRow="{first_row}" w:lastRow="{last_row}" w:firstColumn="{first_col}" '
        f'w:lastColumn="{last_col}" w:noHBand="{1 - rows}" w:noVBand="{1 - cols}"'
    )


def table_style(
    style_id: str,
    conditions: list[tuple[str, str, str]],
    *,
    row_band: int | None = None,
    col_band: int | None = None,
    width: str = "",
    layout: str = "",
    whole: str = "",
    cell_margins: str = "",
    cell: str = "",
    default: bool = False,
) -> str:
    """A table style with single borders whose conditional formats give a text colour and a
    cell fill each. width, layout and cell_margins go into its w:tblPr in their places
    (w:tblW before the borders, w:tblLayout and then w:tblCellMar after them); whole is the
    w:pPr and w:rPr of the whole table, and cell its w:tcPr. default marks the style
    w:default."""
    bands = ""
    if row_band is not None:
        bands += f'<w:tblStyleRowBandSize w:val="{row_band}"/>'
    if col_band is not None:
        bands += f'<w:tblStyleColBandSize w:val="{col_band}"/>'
    sides = ("top", "left", "bottom", "right", "insideH", "insideV")
    borders = "<w:tblBorders>" + "".join(border(s) for s in sides) + "</w:tblBorders>"
    overrides = "".join(
        f'<w:tblStylePr w:type="{kind}"><w:rPr><w:color w:val="{color}"/></w:rPr>'
        f'<w:tcPr><w:shd w:val="clear" w:color="auto" w:fill="{fill}"/></w:tcPr>'
        "</w:tblStylePr>"
        for kind, color, fill in conditions
    )
    marked = ' w:default="1"' if default else ""
    return (
        f'<w:style w:type="table"{marked} w:customStyle="1" w:styleId="{style_id}">'
        f'<w:name w:val="{style_id}"/><w:basedOn w:val="TableNormal"/>{whole}'
        f"<w:tblPr>{bands}{width}{borders}{layout}{cell_margins}</w:tblPr>{cell}{overrides}"
        "</w:style>"
    )


def styled_table(
    style_id: str | None,
    cells: list[list[str]],
    *,
    look_attributes: str | None = None,
    widths: list[int] | None = None,
    grid: list[int] | None = None,
    header_rows: int | tuple[int, ...] = 0,
) -> str:
    """A table in the table style, or in none when style_id is None; cells holds the
    paragraphs of each cell, row by row. look_attributes None leaves w:tblLook out. widths
    gives the grid and each cell's width; None leaves the table and cell widths out, which
    leaves them to the table style or to Word, over the given grid (an even one by
    default). The first header_rows rows, or the rows a tuple numbers from 1, repeat as
    header rows (w:tblHeader)."""
    cols = len(cells[0])
    grid = widths or grid or [TEXT_W // cols] * cols
    if len(grid) != cols:
        raise ValueError("the grid has a column for every cell of a row")
    if isinstance(header_rows, int):
        header_rows = tuple(range(1, header_rows + 1))
    tbl_pr = f'<w:tblStyle w:val="{style_id}"/>' if style_id is not None else ""
    if widths:
        tbl_pr += f'<w:tblW w:w="{sum(widths)}" w:type="dxa"/>'
    if look_attributes is not None:
        tbl_pr += f"<w:tblLook {look_attributes}/>"
    grid_xml = "".join(f'<w:gridCol w:w="{w}"/>' for w in grid)
    rows = []
    for number, row in enumerate(cells):
        if len(row) != cols:
            raise ValueError("every row has as many cells as the first")
        tcs = []
        for content, width in zip(row, grid):
            tc_pr = f'<w:tcPr><w:tcW w:w="{width}" w:type="dxa"/></w:tcPr>' if widths else ""
            tcs.append(f"<w:tc>{tc_pr}{content}</w:tc>")
        tr_pr = "<w:trPr><w:tblHeader/></w:trPr>" if number + 1 in header_rows else ""
        rows.append(f"<w:tr>{tr_pr}{''.join(tcs)}</w:tr>")
    return (
        f"<w:tbl><w:tblPr>{tbl_pr}</w:tblPr><w:tblGrid>{grid_xml}</w:tblGrid>"
        f"{''.join(rows)}</w:tbl>"
    )


def named_cells(rows: int, cols: int) -> list[list[str]]:
    """Cells holding r<row>c<column>, so that formatting.json says which cell each is."""
    return [
        [para(run(f"r{r}c{c}")) for c in range(1, cols + 1)] for r in range(1, rows + 1)
    ]


def table_case(n: int, label: str, table_xml: str) -> str:
    """A labelled table, and an empty paragraph after it, so that no two tables touch."""
    return para(run(f"Case {n:02d}: {label}")) + table_xml + para()


def table_style_look() -> Doc:
    even = [TEXT_W // 5] * 5
    cases = [
        ("every condition on", look(1, 1, 1, 1, 1, 1)),
        ("no w:tblLook", None),
        ("first row and last column on, the rest off", look(1, 0, 0, 1, 0, 0)),
        ("only the old bitmask, w:val 04A0", 'w:val="04A0"'),
        ("w:val 04A0 and w:firstRow 0", 'w:val="04A0" w:firstRow="0"'),
        # #172: are the options a partial w:tblLook leaves out off or on?
        ("only w:firstRow 1", 'w:firstRow="1"'),
    ]
    body = "".join(
        table_case(
            n, label,
            styled_table("Conditions", named_cells(5, 5), look_attributes=attrs, widths=even),
        )
        for n, (label, attrs) in enumerate(cases, 1)
    )
    return Doc(
        "E-table-style-look",
        "Which conditional format of a table style each cell of a 5x5 table takes, by its "
        "w:tblLook: every condition on, none written, first row and last column only, the "
        "old bitmask alone and with a newer attribute, and only w:firstRow; each format "
        "gives a text colour of its own, which formatting.json records, and a grey of its "
        "own",
        body,
        styles=table_style("Conditions", CONDITIONS, row_band=1, col_band=1),
    )


def table_style_bands() -> Doc:
    rows_only, cols_only = look(0, 0, 0, 0, 1, 0), look(0, 0, 0, 0, 0, 1)
    styles = "".join(
        [
            table_style("RowBandsUnset", ROW_BANDS),
            table_style("RowBands0", ROW_BANDS, row_band=0),
            table_style("RowBands1", ROW_BANDS, row_band=1),
            table_style("RowBands2", ROW_BANDS, row_band=2),
            table_style("ColBands2", COL_BANDS, col_band=2),
        ]
    )
    cases = [
        ("row bands, no band size written", "RowBandsUnset", 6, 3, rows_only),
        ("row band size 0", "RowBands0", 6, 3, rows_only),
        ("row band size 1", "RowBands1", 6, 3, rows_only),
        ("row band size 2", "RowBands2", 6, 3, rows_only),
        ("column band size 2", "ColBands2", 3, 6, cols_only),
    ]
    body = "".join(
        table_case(
            n, label,
            styled_table(style_id, named_cells(rows, cols), look_attributes=attrs,
                         widths=[TEXT_W // cols] * cols),
        )
        for n, (label, style_id, rows, cols, attrs) in enumerate(cases, 1)
    )
    return Doc(
        "E-table-style-bands",
        "How many rows or columns each band of a table style spans: row band sizes of 0, 1 "
        "and 2 and none written, and a column band size of 2; each band gives a text colour "
        "of its own and a grey of its own",
        body,
        styles=styles,
    )


def table_style_bands_5() -> Doc:
    # MS-OI29500 §17.7.6.7(c): Word restricts the band size to 0 to 3 (#172). ECMA-376's
    # schema allows any integer, but the Open XML SDK's does not allow more than 3. A
    # document of its own, so that a file Word refuses costs no other case.
    body = table_case(
        1, "row band size 5, which Word restricts to 0 to 3",
        styled_table("RowBands5", named_cells(8, 3), look_attributes=look(0, 0, 0, 0, 1, 0),
                     widths=[TEXT_W // 3] * 3),
    )
    return Doc(
        "E-table-style-bands-5",
        "How many rows each band of a table style spans with a row band size of 5, above the "
        "3 Word allows: by 5, by 3, by 1 or not at all; each band gives a text colour of its "
        "own and a grey of its own",
        body,
        styles=table_style("RowBands5", ROW_BANDS, row_band=5),
    )


def table_style_size(size: int, setting: int | None, mode: int = 15) -> Doc:
    # [MS-DOCX] 2.3.1, overrideTableStyleFontSizeAndJustification: when it is false, a
    # default paragraph style of 11 or 12 pt does not override a table style's font size,
    # and a justification of left does not override its justification. Word writes the
    # setting only in mode 15; the mode-14 twins lack it the way documents of Word 2010
    # do, in case Word adds it to the mode-15 documents that leave it out when it saves
    # them again.
    big = table_style(
        "Big", [],
        whole='<w:pPr><w:jc w:val="center"/></w:pPr>'
        '<w:rPr><w:sz w:val="28"/><w:szCs w:val="28"/></w:rPr>',
    )
    half = [TEXT_W // 2] * 2
    hp = half_points(size)
    said = {1: "on", None: "not written"}[setting]
    if mode != 15:
        said = f"not written, in compatibility mode {mode}"
    body = table_case(
        1, f"a table in the style Big (14 pt, centred); Normal {size} pt, left",
        styled_table("Big", named_cells(2, 2), widths=half),
    ) + para(run("Case 02: a paragraph after the table, in Normal"))
    suffix = "" if setting == 1 else "-none" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-table-style-size-{size}pt{suffix}",
        f"Whether a Normal style of {size} pt, justified left, overrides the 14 pt and the "
        "centring of a table style, with the setting overrideTableStyleFontSizeAndJustification "
        f"{said}",
        body,
        styles=big,
        normal_props=f'<w:pPr><w:jc w:val="left"/></w:pPr>'
        f'<w:rPr><w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/></w:rPr>',
        mode=mode,
        compat_values=(
            (("overrideTableStyleFontSizeAndJustification", setting),) if mode == 15 else ()
        ),
    )


def table_style_not_allowed() -> Doc:
    # MS-OI29500 §17.7.6.4(a): Word does not allow w:tblW and w:tblLayout in a table
    # style's w:tblPr. A document of its own, so that a file Word refuses costs no other
    # case. The tables give no width of their own, over a grid of two 40 pt columns, 80 pt
    # in all, that each hold one word wider than 40 pt (77.4 pt in Carlito, 176 pt for the
    # table with the cell margins): an autofit column widens for it, a fixed one does not.
    # A width alone shows only if it is wider than the autofit table, so Width5000 gives
    # 250 pt; Width2000's 100 pt shows only together with its fixed layout.
    styles = "".join(
        [
            table_style("Width2000", [], width='<w:tblW w:w="2000" w:type="dxa"/>',
                        layout='<w:tblLayout w:type="fixed"/>'),
            table_style("NoWidth", []),
            table_style("Width5000", [], width='<w:tblW w:w="5000" w:type="dxa"/>'),
            table_style("FixedOnly", [], layout='<w:tblLayout w:type="fixed"/>'),
        ]
    )
    cells = [[para(run("Hamburgefontsiv")), para(run("Hamburgefontsiv"))]]
    narrow = [800, 800]
    body = table_case(
        1, "the style Width2000 gives w:tblW 100 pt and a fixed layout; a grid of two 40 pt "
        "columns, each holding one word wider than 40 pt",
        styled_table("Width2000", cells, grid=narrow),
    ) + table_case(
        2, "the style NoWidth, otherwise the same", styled_table("NoWidth", cells, grid=narrow)
    ) + table_case(
        3, "the style Width5000 gives only w:tblW 250 pt, otherwise the same",
        styled_table("Width5000", cells, grid=narrow),
    ) + table_case(
        4, "the style FixedOnly gives only a fixed layout, otherwise the same",
        styled_table("FixedOnly", cells, grid=narrow),
    )
    return Doc(
        "E-table-style-not-allowed",
        "Whether Word opens table styles whose w:tblPr holds w:tblW or w:tblLayout, which "
        "MS-OI29500 says it does not allow, and whether a table without its own width or "
        "layout takes them: both, the width alone (250 pt, wider than the table's autofit "
        "176 pt) and the fixed layout alone",
        body,
        styles=styles,
    )


def char_styled(value: str, style_id: str) -> str:
    """A paragraph whose one run is in the character style."""
    return para(f'<w:r><w:rPr><w:rStyle w:val="{style_id}"/></w:rPr>{text(value)}</w:r>')


# How Word combines bold, a toggle property, across styles (MS-OI29500 §17.7.3(a)): it starts
# from the document defaults, and each style whose value differs from them flips the result.
# E-style-toggles and E-style-toggles-defaults show it for paragraph and character styles.
# For a table style, the lowest style, two readings remain: it is one more such level (L),
# or its value is the base the styles above count from (B, a reading of MS-OI29500
# §17.7.6(b): "Word resets the value of the toggle property to the value specified by the
# table style if a value is present"). At the table style itself both give the same; they
# part in the styles above it. formatting.json records whether each cell's first character
# is bold.
def table_style_toggles() -> Doc:
    styles = "".join(
        [
            table_style("BoldTable", [], whole="<w:rPr><w:b/><w:bCs/></w:rPr>"),
            style("paragraph", "BoldPara", "<w:b/><w:bCs/>", based_on="Normal"),
            style("character", "CharBold", "<w:b/><w:bCs/>"),
        ]
    )
    # Defaults not bold: in BoldPara and in CharBold, L flips twice (not bold) and B keeps
    # the base (bold); in Normal both give bold. MS-OI29500 §17.7.8(a), a paragraph style
    # that resets the value, would also give bold in BoldPara, but not in CharBold.
    cells = [[
        para(run("in BoldPara"), p_style="BoldPara"),
        para(run("in Normal")),
        char_styled("in CharBold", "CharBold"),
    ]]
    body = table_case(
        1, "the table style BoldTable (bold); a paragraph in BoldPara (bold), one in Normal, "
        "and one in Normal whose run is in CharBold (bold)",
        styled_table("BoldTable", cells, widths=[TEXT_W // 3] * 3),
    )
    return Doc(
        "E-table-style-toggles",
        "How a bold table style combines with a bold paragraph style and a bold character "
        "style, with document defaults that are not bold: as one more toggle level, which "
        "gives not bold in both, or as the base they count from, which gives bold",
        body,
        styles=styles,
    )


def table_style_toggles_defaults() -> Doc:
    styles = "".join(
        [
            table_style("BoldOn", [], whole="<w:rPr><w:b/><w:bCs/></w:rPr>"),
            table_style("BoldOff", [], whole='<w:rPr><w:b w:val="0"/><w:bCs w:val="0"/></w:rPr>'),
            style("character", "CharBold", "<w:b/><w:bCs/>"),
            style("character", "CharBoldOff", '<w:b w:val="0"/><w:bCs w:val="0"/>'),
        ]
    )
    # Defaults bold. In Normal, BoldOff gives not bold under both readings, and bold if Word
    # ignored the table style or followed the standard's own rule, which MS-OI29500
    # §17.7.6(b) quotes: a table style's false leaves the value as it is, and its true
    # toggles the level before it. BoldOn gives bold under both readings and if ignored, and
    # not bold only under that rule, so the two cells together tell the four apart. Under
    # BoldOff, a run in CharBoldOff is bold under L (two flips) and not bold under B (same
    # as the base); a run in CharBold is not bold under L (one flip) and bold under B.
    off_cells = [[
        para(run("in Normal")),
        char_styled("in CharBoldOff", "CharBoldOff"),
        char_styled("in CharBold", "CharBold"),
    ]]
    body = table_case(
        1, "the table style BoldOn (w:b on); a paragraph in Normal",
        styled_table("BoldOn", [[para(run("in Normal"))]], widths=[TEXT_W // 3]),
    ) + table_case(
        2, "the table style BoldOff (w:b off); a paragraph in Normal, one whose run is in "
        "CharBoldOff (w:b off), and one whose run is in CharBold (w:b on)",
        styled_table("BoldOff", off_cells, widths=[TEXT_W // 3] * 3),
    )
    return Doc(
        "E-table-style-toggles-defaults",
        "With bold document defaults, whether a table style's w:b off applies and whether its "
        "w:b on toggles the defaults off, as the standard says; and how a character style's "
        "bold combines with a table style's w:b off: as one more toggle level, which gives "
        "bold for CharBoldOff and not bold for CharBold, or as the base they count from, "
        "which gives the reverse",
        body,
        styles=styles,
        run_defaults_extra="<w:b/><w:bCs/>",
    )


def table_style_header_rows(setting: int) -> Doc:
    # #172: whether Word gives the first-row format of a table style to every header row
    # (w:tblHeader), by the setting differentiateMultirowTableHeaders ([MS-DOCX] 2.3.4).
    # The style also bands rows by one. [MS-DOCX] 2.3.4 says the setting decides whether the
    # conditional formatting of table rows applies to multi-row headers; whether that
    # includes the bands is a reading, which the render shows.
    formats = [c for c in CONDITIONS if c[0] == "firstRow"] + ROW_BANDS
    header = table_style("HeaderRows", formats, row_band=1)
    body = table_case(
        1, "rows 1 and 2 are header rows (w:tblHeader); the style formats its first row and "
        "bands rows by one",
        styled_table("HeaderRows", named_cells(6, 3), look_attributes=look(1, 0, 0, 0, 1, 0),
                     widths=[TEXT_W // 3] * 3, header_rows=2),
    )
    said = {1: "on", 0: "off"}[setting]
    return Doc(
        f"E-table-style-header-rows-{said}",
        "Which header rows of a table take its style's first-row format, with the setting "
        f"differentiateMultirowTableHeaders {said}: two header rows, then four banded rows; "
        "each format gives a text colour and a grey",
        body,
        styles=header,
        compat_values=(("differentiateMultirowTableHeaders", setting),),
    )


# Table autofit, rows across pages and repeated header rows (#368, layout plan PR 13).
# Calibri 11 pt, A4, 72 pt margins. A cell is (paragraphs, w:tcPr content); a row is its
# cells, or (cells, w:trPr content).
def cell(content: str, tc_pr: str = "") -> tuple[str, str]:
    return content, tc_pr


def width(value: int | None, kind: str) -> str:
    """A w:tcW: kind dxa (twips), pct (fiftieths of a percent) or auto (value 0)."""
    return f'<w:tcW w:w="{value or 0}" w:type="{kind}"/>'


def rule_table(
    rows: list,
    grid: list[int],
    *,
    tbl_w: tuple[int, str] | None = (0, "auto"),
    fixed: bool = False,
    border_eighths: int = 4,
    borders: dict[str, int] | None = None,
    cell_margins: str = (
        '<w:left w:w="108" w:type="dxa"/><w:right w:w="108" w:type="dxa"/>'
    ),
    ind: int | None = None,
) -> str:
    """A table with single borders border_eighths eighths of a point wide (4 for 0.5 pt), or
    as wide as borders gives for each side, the grid saved as given, w:tblW as (value, type)
    or none, an autofit layout unless fixed, and the table's cell margins (the content of
    its w:tblCellMar), and its w:tblInd in twips unless ind is None. rows holds each row's
    cells, or (cells, w:trPr content)."""
    tbl_pr = ""
    if tbl_w is not None:
        tbl_pr += f'<w:tblW w:w="{tbl_w[0]}" w:type="{tbl_w[1]}"/>'
    if ind is not None:
        tbl_pr += f'<w:tblInd w:w="{ind}" w:type="dxa"/>'
    sides = ("top", "left", "bottom", "right", "insideH", "insideV")
    eighths = borders or dict.fromkeys(sides, border_eighths)
    tbl_pr += "<w:tblBorders>" + "".join(
        f'<w:{s} w:val="single" w:sz="{eighths[s]}" w:space="0" w:color="000000"/>'
        for s in sides
    ) + "</w:tblBorders>"
    if fixed:
        tbl_pr += '<w:tblLayout w:type="fixed"/>'
    tbl_pr += f"<w:tblCellMar>{cell_margins}</w:tblCellMar>"
    grid_xml = "".join(f'<w:gridCol w:w="{w}"/>' for w in grid)
    trs = []
    for row in rows:
        cells, tr_pr = row if isinstance(row, tuple) else (row, "")
        tcs = "".join(
            f"<w:tc>{f'<w:tcPr>{tc_pr}</w:tcPr>' if tc_pr else ''}{content}</w:tc>"
            for content, tc_pr in cells
        )
        trs.append(f"<w:tr>{f'<w:trPr>{tr_pr}</w:trPr>' if tr_pr else ''}{tcs}</w:tr>")
    return (
        f"<w:tbl><w:tblPr>{tbl_pr}</w:tblPr><w:tblGrid>{grid_xml}</w:tblGrid>"
        f"{''.join(trs)}</w:tbl>"
    )


# Short texts of different lengths, so that autofit gives the columns different widths.
AUTOFIT_TEXTS = ("Ab", "A longer cell of several words", "Middle text")
# A word no line can break, for the unbreakable minimum of a column.
AUTOFIT_WORD = "Interdepartmentalisationsprocedurecharacteristically"
EVEN_GRID = [TEXT_W // 3] * 3


def autofit_cells(tc_prs: list[str]) -> list:
    """Two rows of AUTOFIT_TEXTS, each cell with the w:tcPr content of its column."""
    return [
        [cell(para(run(f"{t} r{r}")), tc) for t, tc in zip(AUTOFIT_TEXTS, tc_prs)]
        for r in (1, 2)
    ]


def autofit_widths_cases() -> list[tuple[str, str]]:
    """Cases 2 to 5 of #368, which compatibility mode 14 repeats."""
    return [
        ("w:tblW 100 % (pct 5000), cells auto",
         rule_table(autofit_cells([width(0, "auto")] * 3), EVEN_GRID, tbl_w=(5000, "pct"))),
        ("w:tblW auto, cells of 72 pt each (216 pt, less than the 451.3 pt text width)",
         rule_table(autofit_cells([width(1440, "dxa")] * 3), [1440] * 3)),
        ("w:tblW auto, cells of 200 pt each (600 pt, more than the text width)",
         rule_table(autofit_cells([width(4000, "dxa")] * 3), [4000] * 3)),
        ("w:tblW auto, cells of 40 % each (120 %)",
         rule_table(autofit_cells([width(2000, "pct")] * 3), EVEN_GRID)),
    ]


def autofit_setting_cases(first: int) -> list[tuple[int, str, str]]:
    """Cases the settings of mode 14 act on (ISO/IEC 29500 §17.15.3): w:growAutofit, minimum
    content widths that sum to more than the text width; w:doNotAutofitConstrainedTables, an
    autofit table beside a floating picture with square wrap."""
    auto = width(0, "auto")
    picture = vml_picture(
        "image1.png", "f1",
        "position:absolute;margin-left:0;margin-top:0;width:216pt;height:108pt;z-index:1;"
        "mso-position-horizontal-relative:margin;mso-position-vertical-relative:text",
        "square", first=True)
    return [
        (first, f"three cells each holding {AUTOFIT_WORD}, together wider than the text width",
         rule_table([[cell(para(run(AUTOFIT_WORD)), auto)] * 3], EVEN_GRID)),
        (first + 1, "a floating picture of 216 x 108 pt at the left margin, square wrap, then "
                    "an autofit table (cells auto) beside it, whose content is wider than the "
                    "room beside the picture",
         para(picture + run("The picture is anchored here.")) + rule_table(
             autofit_cells([auto] * 3), EVEN_GRID)),
    ]


def autofit_doc(name: str, purpose: str, cases: list[tuple[str, str]], **options) -> Doc:
    """The labelled cases, then the end; the picture of autofit_setting_cases when a case
    holds it."""
    body = "".join(table_case(n, label, xml) for n, label, xml in cases)
    media = (("image1.png", grey_png(96, 48)),) if "<v:imagedata" in body else ()
    return Doc(name, purpose, body + para(run("End of the document.")), media=media,
               **options)


def table_autofit() -> Doc:
    auto = width(0, "auto")
    nested = rule_table(
        [[cell(para(run(f"in{r}{c}"))) for c in "ab"] for r in (1, 2)], [1500, 1500]
    )
    cases = [
        (1, "no widths: w:tblW auto, no w:tcW, an even grid saved by us that autofit replaces",
         rule_table(autofit_cells([""] * 3), EVEN_GRID)),
        *[(n, label, xml) for n, (label, xml) in zip(range(2, 6), autofit_widths_cases())],
        (6, f"one cell holds the single word {AUTOFIT_WORD}, in a column of 36 pt",
         rule_table([[cell(para(run(AUTOFIT_WORD)), width(720, "dxa")),
                      cell(para(run("Short")), auto), cell(para(run("Other")), auto)]],
                    [720, 4153, 4153])),
        (7, "a nested table of two auto columns in the first cell",
         rule_table([[cell(para(run("Outer a")) + nested + para(), auto),
                      cell(para(run("Outer b")), auto)]], [4513, 4513])),
        (8, "row 1: a cell spanning two columns (w:gridSpan 2) of 300 pt; row 2: cells of 50 "
            "and 100 pt",
         rule_table([[cell(para(run("Spanning cell")),
                           width(6000, "dxa") + '<w:gridSpan w:val="2"/>')],
                     [cell(para(run("Fifty")), width(1000, "dxa")),
                      cell(para(run("Hundred")), width(2000, "dxa"))]], [1000, 2000])),
        (10, f"for contrast, a fixed layout (w:tblLayout fixed) of 72 pt columns, the first "
             f"holding {AUTOFIT_WORD}",
         rule_table([[cell(para(run(AUTOFIT_WORD)), width(1440, "dxa")),
                      cell(para(run("Short")), width(1440, "dxa")),
                      cell(para(run("Other")), width(1440, "dxa"))]],
                    [1440] * 3, tbl_w=(4320, "dxa"), fixed=True)),
        *autofit_setting_cases(11),
    ]
    return autofit_doc(
        "E-table-autofit-15",
        "Column widths Word's autofit gives tables from their content and preferred widths "
        "(no widths, 100 %, sums of cell widths below and above the text width, percents "
        "over 100, an unbreakable word, a nested table, a spanning cell; a fixed layout for "
        "contrast; minimum widths wider than the text, a table beside a floating picture), in "
        "compatibility mode 15",
        cases,
    )


def table_autofit_14(flag: str | None) -> Doc:
    said = {None: "", "doNotAutofitConstrainedTables": "-constrained",
            "growAutofit": "-grow"}[flag]
    setting = f", with w:{flag}" if flag else ""
    cases = [(n, label, xml) for n, (label, xml) in zip(range(2, 6), autofit_widths_cases())]
    cases += autofit_setting_cases(11)
    return autofit_doc(
        f"E-table-autofit{said}-14",
        "Column widths Word's autofit gives the tables of cases 2 to 5, 11 and 12 of "
        f"E-table-autofit-15 in compatibility mode 14{setting}",
        cases,
        mode=14,
        compat_flags=(flag,) if flag else (),
    )


def numbered_lines(prefix: str, count: int) -> str:
    """count paragraphs reading <prefix> 01, <prefix> 02, ..., one line each."""
    return "".join(para(run(f"{prefix} {i:02d}")) for i in range(1, count + 1))


def page_case(name: str, purpose: str, label: str, content: str, filler: int = 0) -> Doc:
    """A document of one case of rows across pages: its label, filler lines so that it
    starts low on page 1, and the content, with 6 pt borders that show where Word draws."""
    body = (para(run(f"Case: {label}")) + numbered_lines("Filler", filler) + content
            + para(run("End of the document.")))
    return Doc(name, purpose, body)


def row_cells(texts: list[str]) -> list:
    return [cell(para(run(t))) for t in texts]


def split_row_table(tr_pr: str, lines_in_cell: int) -> str:
    """Three columns; rows 1 and 2 short, row 3 with a cell of lines_in_cell lines."""
    third = [cell(numbered_lines("Long", lines_in_cell)), cell(para(run("r3c2"))),
             cell(para(run("r3c3")))]
    return rule_table(
        [row_cells(["r1c1", "r1c2", "r1c3"]), row_cells(["r2c1", "r2c2", "r2c3"]),
         (third, tr_pr), row_cells(["r4c1", "r4c2", "r4c3"])],
        EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True, border_eighths=48,
    )


def media_id(name: str) -> str:
    """The relationship id of a picture part: rIdimage1 for image1.png."""
    return "rId" + name.rsplit(".", 1)[0]


def grey_png(width_px: int, height_px: int, level: int = 160) -> bytes:
    """A PNG of one grey level, 8-bit greyscale, with no time or other chunk that would vary,
    its pixels in stored deflate blocks (stored_zlib)."""
    def chunk(kind: bytes, data: bytes) -> bytes:
        return (struct.pack(">I", len(data)) + kind + data
                + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF))

    rows = b"".join(b"\x00" + bytes([level]) * width_px for _ in range(height_px))
    header = struct.pack(">IIBBBBB", width_px, height_px, 8, 0, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", stored_zlib(rows)) + chunk(b"IEND", b""))


# The content type of each kind of picture part, by its extension (ECMA-376 Part 2 gives no
# list; these are the types Word writes).
MEDIA_TYPES = {"png": "image/png", "emf": "image/x-emf", "wmf": "image/x-wmf"}


def stored_zlib(data: bytes) -> bytes:
    """data as a zlib stream of stored (uncompressed) deflate blocks (RFC 1950 and 1951,
    §3.2.4): unlike zlib.compress, the same bytes whatever zlib the platform has."""
    blocks = [data[i:i + 65535] for i in range(0, len(data), 65535)] or [b""]
    out = b"\x78\x01"
    for n, block in enumerate(blocks):
        last = 1 if n == len(blocks) - 1 else 0
        out += bytes([last]) + struct.pack("<HH", len(block), len(block) ^ 0xFFFF) + block
    return out + struct.pack(">I", zlib.adler32(data) & 0xFFFFFFFF)


# The picture frame shape type (o:spt 75), as Word writes it into the first w:pict of a
# document that has VML pictures (the re-saved copies under tests/corpus/resaved/ show it).
PICTURE_FRAME = (
    '<v:shapetype id="_x0000_t75" coordsize="21600,21600" o:spt="75" o:preferrelative="t" '
    'path="m@4@5l@4@11@9@11@9@5xe" filled="f" stroked="f"><v:stroke joinstyle="miter"/>'
    '<v:formulas><v:f eqn="if lineDrawn pixelLineWidth 0"/><v:f eqn="sum @0 1 0"/>'
    '<v:f eqn="sum 0 0 @1"/><v:f eqn="prod @2 1 2"/><v:f eqn="prod @3 21600 pixelWidth"/>'
    '<v:f eqn="prod @3 21600 pixelHeight"/><v:f eqn="sum @0 0 1"/><v:f eqn="prod @6 1 2"/>'
    '<v:f eqn="prod @7 21600 pixelWidth"/><v:f eqn="sum @8 21600 0"/>'
    '<v:f eqn="prod @7 21600 pixelHeight"/><v:f eqn="sum @10 21600 0"/></v:formulas>'
    '<v:path o:extrusionok="f" gradientshapeok="t" o:connecttype="rect"/>'
    '<o:lock v:ext="edit" aspectratio="t"/></v:shapetype>'
)


def vml_picture(name: str, shape_id: str, style: str, wrap: str | None = None,
                first: bool = False, props: str = "", wrap_attrs: str = "",
                shape_attrs: str = "") -> str:
    """A run holding a VML picture (w:pict, v:shape of the picture frame type with
    v:imagedata) of the given CSS style; wrap is the w10:wrap type of a floating one, with
    the further attributes wrap_attrs, and shape_attrs are further attributes of its
    v:shape. The first picture of a document defines the shape type (first); props are the
    children of the run's w:rPr."""
    wrap_xml = f'<w10:wrap type="{wrap}"{wrap_attrs}/>' if wrap else ""
    shape_type = PICTURE_FRAME if first else ""
    r_pr = f"<w:rPr>{props}</w:rPr>" if props else ""
    return (f'<w:r>{r_pr}<w:pict>{shape_type}<v:shape id="{shape_id}" '
            f'type="#_x0000_t75" style="{style}"{shape_attrs}>'
            f'<v:imagedata r:id="{media_id(name)}" o:title=""/>{wrap_xml}'
            "</v:shape></w:pict></w:r>")


def vml_pictures() -> Doc:
    # #368, the maintainer's addition: pictures in VML (w:pict), as documents saved by
    # Word 2003 and earlier, and many converted ones, still hold them; inline and floating.
    words = " ".join(["Text around the picture"] * 30)
    inline = "width:72pt;height:36pt"
    tall = "width:36pt;height:48pt"
    floating = ("position:absolute;margin-left:{x}pt;margin-top:{y}pt;width:72pt;"
                "height:72pt;z-index:{z};mso-position-horizontal-relative:{h};"
                "mso-position-vertical-relative:{v}")
    cases = [
        ("an inline picture of 72 x 36 pt between words",
         para(run("Before ") + vml_picture("image1.png", "p1", inline, first=True)
              + run(" after."))),
        ("an inline picture 48 pt tall in a line of 11 pt text: the line grows",
         para(run("Before ") + vml_picture("image2.png", "p2", tall) + run(" after."))),
        ("a floating picture of 72 x 72 pt, 144 pt from the left margin and 6 pt below the "
         "paragraph's top, text wrapped square around it",
         para(vml_picture("image3.png", "p3", floating.format(
             x=144, y=6, z=1, h="margin", v="text"), "square") + run(words))),
        ("a floating picture behind the text (a negative z-index), no wrap",
         para(vml_picture("image3.png", "p4", floating.format(
             x=36, y=0, z=-251658240, h="margin", v="text"), "none") + run(words))),
        ("on a page of its own, a floating picture placed from the page's top left corner, "
         "300 pt across and 150 pt down, text wrapped square",
         para(vml_picture("image3.png", "p5", floating.format(
             x=300, y=150, z=2, h="page", v="page"), "square") + run(words + " " + words))),
    ]
    body = "".join(para(run(f"Case {n:02d}: {label}"), space=spacing(before=12),
                        page_break_before=n == 5) + content
                   for n, (label, content) in enumerate(cases, 1))
    return Doc(
        "E-vml-pictures",
        "Where Word draws VML pictures (w:pict, the picture frame shape type): inline in a "
        "line, taller than the line, floating with square wrap, behind the text and placed "
        "from the page; each picture is a grey PNG of its own size",
        body + para(run("End of the document.")),
        media=(("image1.png", grey_png(96, 48)), ("image2.png", grey_png(48, 64)),
               ("image3.png", grey_png(96, 96))),
    )


def exact_height_overflow() -> Doc:
    # #368, the maintainer's addition: rows of exact height (w:hRule exact) whose content is
    # taller than the row: what Word shows of it, and where the next row starts.
    def exact_table(height_twips: int, content: str, tc_pr: str = "") -> str:
        return rule_table(
            [row_cells(["r1c1", "r1c2", "r1c3"]),
             ([cell(content, tc_pr), cell(para(run("r2c2"))), cell(para(run("r2c3")))],
              f'<w:trHeight w:val="{height_twips}" w:hRule="exact"/>'),
             row_cells(["r3c1", "r3c2", "r3c3"])],
            EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True, border_eighths=12,
        )

    big = para(run("Large text", size=28))
    cases = [
        ("row 2 is exactly 30 pt high and holds 5 lines",
         exact_table(600, numbered_lines("Cut", 5))),
        ("row 2 is exactly 8 pt high and holds one line of 11 pt text",
         exact_table(160, para(run("Small row")))),
        ("row 2 is exactly 20 pt high and holds 28 pt text", exact_table(400, big)),
        ("the same, the cell centred vertically (w:vAlign center)",
         exact_table(400, big, '<w:vAlign w:val="center"/>')),
        ("the same, the cell at the bottom (w:vAlign bottom)",
         exact_table(400, big, '<w:vAlign w:val="bottom"/>')),
        ("row 2 is exactly 20 pt high and holds an inline picture 60 pt tall",
         exact_table(400, para(vml_picture("image1.png", "p1", "width:30pt;height:60pt",
                                           first=True)))),
    ]
    body = "".join(table_case(n, label, xml) for n, (label, xml) in enumerate(cases, 1))
    return Doc(
        "E-table-row-exact-height",
        "What Word shows of rows of exact height (w:trHeight, w:hRule exact) whose content is "
        "taller than the row, and where the next row starts: lines, a row lower than one line, "
        "large text at each vertical alignment, and a picture",
        body + para(run("End of the document.")),
        media=(("image1.png", grey_png(40, 80)),),
    )


def rows_across_pages() -> list[Doc]:
    header = "<w:tblHeader/>"
    header_rows = [(row_cells([f"Head {r}a", f"Head {r}b", f"Head {r}c"]), header)
                   for r in (1, 2)]
    body_rows = [row_cells([f"Body {r:02d}a", f"Body {r:02d}b", f"Body {r:02d}c"])
                 for r in range(1, 61)]
    tall_header = [([cell(numbered_lines(f"Head {r}", 35)), cell(para(run(f"Head {r}b"))),
                     cell(para(run(f"Head {r}c")))], header) for r in (1, 2)]
    inner = rule_table([row_cells([f"Inner {r:02d}a", f"Inner {r:02d}b"]) for r in range(1, 31)],
                       [2000, 2000], tbl_w=(4000, "dxa"), fixed=True, border_eighths=48)
    nested = rule_table(
        [[cell(para(run("Outer cell")) + inner + para()), cell(para(run("Outer b")))]],
        [5000, TEXT_W - 5000], tbl_w=(TEXT_W, "dxa"), fixed=True, border_eighths=48,
    )
    return [
        page_case("E-table-row-split",
                  "Where Word splits a table row across pages, and which 6 pt borders it draws "
                  "at the bottom of page 1 and the top of page 2: the third row holds a cell "
                  "of 40 lines and starts low on page 1",
                  "row 3 holds a cell of 40 lines and starts low on page 1",
                  split_row_table("", 40), filler=30),
        page_case("E-table-row-cant-split",
                  "Where Word puts a table row that may not split (w:cantSplit), starting low "
                  "on page 1 with a cell of 40 lines",
                  "row 3 has w:cantSplit, holds a cell of 40 lines and starts low on page 1",
                  split_row_table("<w:cantSplit/>", 40), filler=30),
        page_case("E-table-row-cant-split-tall",
                  "What Word does with a table row that may not split (w:cantSplit) and is "
                  "taller than a page: a cell of 80 lines",
                  "row 3 has w:cantSplit and holds a cell of 80 lines, more than a page",
                  split_row_table("<w:cantSplit/>", 80)),
        page_case("E-table-header-repeat",
                  "Two header rows (w:tblHeader) repeated on every page a table of 60 body "
                  "rows crosses",
                  "rows 1 and 2 are header rows; 60 body rows follow",
                  rule_table(header_rows + body_rows, EVEN_GRID, tbl_w=(TEXT_W, "dxa"),
                             fixed=True, border_eighths=48)),
        page_case("E-table-header-repeat-tall",
                  "Whether Word repeats header rows (w:tblHeader) that alone take more than a "
                  "page: two header rows of 35 lines each, then 60 body rows, which cross at "
                  "least one more page",
                  "rows 1 and 2 are header rows of 35 lines each; 60 body rows follow",
                  rule_table(tall_header + body_rows, EVEN_GRID, tbl_w=(TEXT_W, "dxa"),
                             fixed=True, border_eighths=48)),
        page_case("E-table-row-split-nested",
                  "Where Word splits a row whose cell holds a nested table of 30 rows, "
                  "starting low on page 1",
                  "the outer row's first cell holds a nested table of 30 rows; it starts low "
                  "on page 1",
                  nested, filler=30),
    ]


# Lines and drawing (#186, layout-engine.md E6 and E27 to E33). Calibri 11 pt unless a case
# says otherwise; each case labels itself, and the sample it is about follows in a run of
# its own, so the word boxes of geometry.json show the sample alone.
def styled_run(value: str, props: str) -> str:
    """A run of text with these run properties (the children of w:rPr, in schema order)."""
    return f"<w:r>{f'<w:rPr>{props}</w:rPr>' if props else ''}{text(value)}</w:r>"


def soft_hyphenated(word: str, props: str) -> str:
    """A run of the word with a soft hyphen (w:softHyphen) at every hyphen in it."""
    pieces = word.split("-")
    inner = "<w:softHyphen/>".join(text(piece) for piece in pieces)
    return f"<w:r>{f'<w:rPr>{props}</w:rPr>' if props else ''}{inner}</w:r>"


def tab_run(props: str = "") -> str:
    return f"<w:r>{f'<w:rPr>{props}</w:rPr>' if props else ''}<w:tab/></w:r>"


def labelled(n: int, label: str, *samples: str, **props) -> str:
    """A paragraph: the case's label in a run of its own, then the samples."""
    return para(run(f"Case {n:02d}: {label}: ") + "".join(samples), **props)


# A word long enough to break at one of its soft hyphens in a narrow paragraph.
LONG_WORD = "ex-tra-or-di-nar-i-ly"
# One word of 150 letters with a soft hyphen after every syllable: wider than NARROW's 150
# pt even condensed, so its lines can only break at its soft hyphens.
LONGER_WORD = "-".join([LONG_WORD] * 10)
# A right indent that leaves 150 pt for the text.
NARROW = {"right": TEXT_W - 3000}


def spacing_condensed() -> Doc:
    cases = []
    for points in (3, 6):
        props = f'<w:spacing w:val="{-twips(points)}"/>'
        said = f"condensed by {points} pt"
        # At 11 pt, most letters are narrower than 6 pt, and condensed by 6 pt the word
        # would take no room; at 24 pt it still fills three lines.
        long_props, size = props, ""
        if points == 6:
            long_props, size = props + '<w:sz w:val="48"/><w:szCs w:val="48"/>', ", 24 pt text"
        cases += [
            (f"{said}{size}, a narrow paragraph of one long word with soft hyphens",
             [soft_hyphenated(LONGER_WORD, long_props)], {"ind": NARROW}),
            (f"{said}, characters after spaces", [styled_run("a b c d e f", props)], {}),
            (f"{said}, zero-width spaces (U+200B) between letters",
             [styled_run("ab\u200bcd\u200bef", props)], {}),
            (f"{said}, after a right tab", [tab_run(), styled_run("at the end", props)],
             {"tabs": [("right", TEXT_W)]}),
            (f"{said}, narrow letters", [styled_run("iiiii lllll", props)], {}),
        ]
    body = "".join(
        labelled(n, label, *samples, **props) for n, (label, samples, props) in enumerate(cases, 1)
    )
    return Doc(
        "E-spacing-condensed",
        "Letter spacing (w:spacing) of -3 and -6 pt: on text that breaks at a soft hyphen, "
        "after a space, on zero-width spaces, after a right tab, and on letters narrower than "
        "the spacing, which would go below zero width",
        body,
    )


def tab_margin() -> Doc:
    # The text runs from 0 to TEXT_W; a stop at TEXT_W + 360 is in the right margin, one at
    # PAGE_W - MARGIN + 360 is past the edge of the page.
    in_margin, past_edge = TEXT_W + 360, PAGE_W - MARGIN + 360
    cases = [
        ("a left stop 18 pt into the right margin", [("left", in_margin)]),
        ("a left stop 18 pt past the right edge of the page", [("left", past_edge)]),
        ("a right stop 18 pt into the right margin", [("right", in_margin)]),
    ]
    body = "".join(
        labelled(n, label, styled_run("before", ""), tab_run(), styled_run("after", ""),
                 tabs=stops)
        for n, (label, stops) in enumerate(cases, 1)
    )
    # A tab after "(", where no line may break, near the end of the line: one of these
    # lengths puts it past the last default stop the line has room for.
    for n, count in enumerate((86, 88, 90, 92, 94), len(cases) + 1):
        body += para(
            run(f"Case {n:02d}: {count} x, then an opening bracket and two tabs:"),
        ) + para(styled_run("x" * count + "(", "") + tab_run() + tab_run() + styled_run("end", ""))
    return Doc(
        "E-tab-margin",
        "Tab stops in the right margin and past the edge of the page, and two tabs after an "
        "opening bracket near the end of a line, where the line may not break",
        body,
    )


HIGHLIGHT = '<w:highlight w:val="darkYellow"/>'
RUN_SHADING = '<w:shd w:val="clear" w:color="auto" w:fill="D9D9D9"/>'


def highlight() -> Doc:
    base = styled_run("base", "")
    superscript = HIGHLIGHT + '<w:vertAlign w:val="superscript"/>'
    subscript = HIGHLIGHT + '<w:vertAlign w:val="subscript"/>'
    raised = '<w:position w:val="12"/>' + HIGHLIGHT
    cases = [
        ("highlighted", [styled_run("highlighted text", HIGHLIGHT)], {}),
        ("highlighted superscript", [base, styled_run("raised", superscript)], {}),
        ("highlighted subscript", [base, styled_run("lowered", subscript)], {}),
        ("highlighted text raised 6 pt (w:position 12)", [base, styled_run("raised", raised)],
         {}),
        ("highlighted under exact 9 pt line spacing", [styled_run("highlighted text", HIGHLIGHT)],
         {"space": spacing(line=("exact", 9))}),
        ("highlighted words of a justified paragraph, three spaces between them",
         [styled_run("   ".join(["highlighted"] * 18), HIGHLIGHT)], {"jc": "both"}),
        ("highlight and run shading on one run", [styled_run("both", HIGHLIGHT + RUN_SHADING)], {}),
        ("a highlighted tab", [styled_run("before", HIGHLIGHT), tab_run(HIGHLIGHT),
                               styled_run("after", HIGHLIGHT)], {}),
    ]
    body = "".join(
        labelled(n, label, *samples, **props) for n, (label, samples, props) in enumerate(cases, 1)
    )
    return Doc(
        "E-highlight",
        "The box of highlighted text (dark yellow): plain, superscript, subscript and raised "
        "text, under exact line spacing smaller than the font, at the hanging spaces of a "
        "justified line, over run shading, and on a tab",
        body,
    )


# Every value of ST_Underline but none.
UNDERLINES = [
    "single", "words", "double", "thick", "dotted", "dottedHeavy", "dash", "dashedHeavy",
    "dashLong", "dashLongHeavy", "dotDash", "dashDotHeavy", "dotDotDash", "dashDotDotHeavy",
    "wave", "wavyHeavy", "wavyDouble",
]


def underline_props(kind: str) -> str:
    return f'<w:u w:val="{kind}"/>'


def trailing_space_cases(first: int) -> list[str]:
    single = underline_props("single")
    return [
        labelled(first, "underlined words ending a line in three spaces, left aligned",
                 styled_run("underlined   " * 14, single)),
        labelled(first + 1, "underlined words ending a line in three spaces, justified",
                 styled_run("underlined   " * 14, single), jc="both"),
    ]


def underline() -> Doc:
    body = "".join(
        labelled(
            n, f"underline {kind}", styled_run("underlined sample text", underline_props(kind))
        )
        for n, kind in enumerate(UNDERLINES, 1)
    )
    n = len(UNDERLINES)
    single = underline_props("single")
    body += labelled(n + 1, "single under small capitals",
                     styled_run("Small Capitals", "<w:smallCaps/>" + single))
    body += labelled(n + 2, "single under a superscript in a word",
                     styled_run("1", single),
                     styled_run("st", single + '<w:vertAlign w:val="superscript"/>'),
                     styled_run(" place", single))
    body += labelled(n + 3, "single under a tab", styled_run("before", single), tab_run(single),
                     styled_run("after", single))
    body += labelled(n + 4, "words only, in a narrow paragraph that breaks at soft hyphens",
                     soft_hyphenated(" ".join([LONG_WORD] * 6), underline_props("words")),
                     ind=NARROW)
    body += "".join(trailing_space_cases(n + 5))
    return Doc(
        "E-underline",
        "Every kind of underline (w:u), and single underline under small capitals, under a "
        "superscript in a word and under a tab; words-only underline at soft hyphen breaks; "
        "underlined spaces at the end of a line without w:ulTrailSpace",
        body,
    )


def underline_trail_space() -> Doc:
    return Doc(
        "E-underline-trailspace",
        "Underlined spaces at the end of a line with the w:compat setting ulTrailSpace, the "
        "same cases as the last two of E-underline",
        "".join(trailing_space_cases(1)),
        compat_flags=("ulTrailSpace",),
    )


def strike() -> Doc:
    cases = []
    for size in (11, 24):
        for kind in ("strike", "dstrike"):
            said = "single" if kind == "strike" else "double"
            hp = half_points(size)
            cases.append((f"{said} strikethrough, {size} pt",
                          f'<w:{kind}/><w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/>'))
    body = "".join(
        labelled(n, label, styled_run("struck through", props))
        for n, (label, props) in enumerate(cases, 1)
    )
    return Doc(
        "E-strike",
        "Single and double strikethrough at 11 and 24 pt: where each line is drawn and how "
        "thick",
        body,
    )


LEADERS = ["dot", "hyphen", "middleDot", "underscore", "heavy"]
LEADER_STOPS = [("left", 4320, "x"), ("right", 4320, "x"), ("center", 4320, "x"),
                ("decimal", 4320, "12.34")]


def tab_leader() -> Doc:
    # Each label in a paragraph of its own: the sample starts with its tab at the left
    # margin, so the leader runs from there to the stop at 216 pt.
    body, n = "", 0
    for leader in LEADERS:
        for kind, pos, after in LEADER_STOPS:
            n += 1
            body += para(run(f"Case {n:02d}: {leader} leader to a {kind} stop at 216 pt:"))
            body += para(tab_run() + styled_run(after, ""), tabs=[(kind, pos, leader)])
    extra = [
        ("dot leader at 1 pt", '<w:sz w:val="2"/><w:szCs w:val="2"/>'),
        ("dot leader at a character scale of 50 %", '<w:w w:val="50"/>'),
        ("dot leader under an underlined tab", underline_props("single")),
    ]
    for label, props in extra:
        n += 1
        body += para(run(f"Case {n:02d}: {label}:"))
        body += para(tab_run(props) + styled_run("x", ""), tabs=[("left", 4320, "dot")])
    return Doc(
        "E-tab-leader",
        "Tab leaders (dot, hyphen, middle dot, underscore, heavy) to left, right, centre and "
        "decimal stops, and a dot leader at 1 pt, at a character scale of 50 % and under an "
        "underlined tab: how many glyphs, where the last ends, where line leaders lie",
        body,
    )


def bar_tab() -> Doc:
    two_lines = "two lines of text in one paragraph with a bar tab at 144 pt, " * 2
    cases = [
        ("single spacing", {}),
        ("1.5 lines spacing", {"space": spacing(line=("auto", 360))}),
        ("exact 18 pt spacing", {"space": spacing(line=("exact", 18))}),
        ("12 pt before and after", {"space": spacing(before=12, after=12)}),
        ("dark paragraph shading", {"shading": "404040"}),
    ]
    body = "".join(
        labelled(n, label, styled_run(two_lines, ""), tabs=[("bar", 2880)], **props)
        for n, (label, props) in enumerate(cases, 1)
    )
    # Two paragraphs in a row with the same bar tab: one line, or two?
    n = len(cases) + 1
    body += labelled(n, "the first of two paragraphs with a bar tab", tabs=[("bar", 2880)])
    body += labelled(n + 1, "the second of two paragraphs with a bar tab", tabs=[("bar", 2880)])
    return Doc(
        "E-bar-tab",
        "Bar tabs (w:tab w:val=bar) through paragraphs with single, 1.5 and exact spacing, "
        "with space before and after, on dark paragraph shading, and in two paragraphs in a "
        "row: their width, extent and colour",
        body,
    )


# Greys of 10 % to 90 % black, and a few saturated colours.
AUTO_COLOR_FILLS = [(f"{k * 10} % grey", f"{round(255 * (1 - k / 10)):02X}" * 3)
                    for k in range(1, 10)] + [
    ("red", "FF0000"), ("green", "00B050"), ("blue", "0000FF"), ("yellow", "FFFF00"),
    ("dark blue", "002060"),
]


def auto_color() -> Doc:
    body, n = "", 0
    for name, fill in AUTO_COLOR_FILLS:
        n += 1
        shade = f'<w:shd w:val="clear" w:color="auto" w:fill="{fill}"/>'
        body += labelled(n, f"run shading {name} ({fill})", styled_run("automatic colour", shade))
        n += 1
        body += labelled(n, f"paragraph shading {name} ({fill})",
                         styled_run("automatic colour", ""), shading=fill)
    return Doc(
        "E-auto-color",
        "Text in the automatic colour on run shading and on paragraph shading of greys from "
        "10 % to 90 % and of a few saturated colours: where Word turns it white",
        body,
    )


def superscript() -> Doc:
    cases = []
    for size in (11, 24):
        hp = half_points(size)
        size_props = f'<w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/>'
        for kind in ("superscript", "subscript"):
            cases.append((f"{kind} at {size} pt", size_props, kind))
    body = "".join(
        labelled(n, label, styled_run("Base", props),
                 styled_run("123", props + f'<w:vertAlign w:val="{kind}"/>'))
        for n, (label, props, kind) in enumerate(cases, 1)
    )
    return Doc(
        "E-superscript",
        "The size and the baseline shift of superscript and subscript text at 11 and 24 pt",
        body,
    )


# Pages (#186, layout-engine.md E10, E11, E13, E21, E26, E34). Every paragraph has exact
# 12 pt line spacing, so that a page holds 58 lines (697.9 pt of text height) and a case
# can put a paragraph at a known line of the page.
EXACT_12 = spacing(line=("exact", 12))
LINES_PER_PAGE = 58


def page_para(content: str = "", **props) -> str:
    return para(content, space=props.pop("space", EXACT_12), **props)


def filler(count: int, label: str, **props) -> str:
    """One paragraph of count lines: the label, then lines numbered from 2."""
    values = [label] + [f"filler line {n}" for n in range(2, count + 1)]
    return page_para(lines(values), **props)


def one_liners(prefix: str, count: int, **props) -> str:
    """count paragraphs of one line each, numbered."""
    return "".join(page_para(run(f"{prefix} {n}"), **props) for n in range(1, count + 1))


def page_footer(name: str = "footer1.xml") -> tuple[str, str]:
    return header_part(name, page_para(run("page ") + page_field()))


def section_odd() -> Doc:
    refs = (("headerReference", "default", "header1.xml"),
            ("footerReference", "default", "footer1.xml"))
    sections = [
        # (label, start type, first page number, page count)
        ("Section 1: one page", None, None, 1),
        ("Section 2: odd page start after a section that ends on an odd page; two pages",
         "oddPage", None, 2),
        ("Section 3: odd page start after a section that ends on an even page",
         "oddPage", None, 1),
        ("Section 4: even page start after a section that ends on an odd page",
         "evenPage", None, 1),
        ("Section 5: even page start after a section that ends on an even page; two pages",
         "evenPage", None, 2),
        # Section 5 ends on an odd page, so Section 6 begins on an even physical page whose
        # restarted number is 1: Section 6 and 7 tell parity by number from parity by
        # physical page.
        ("Section 6: odd page start after a section that ends on an odd page, page numbers "
         "restarted at 1", "oddPage", 1, 1),
        ("Section 7: even page start, page numbers restarted at 1", "evenPage", 1, 1),
    ]
    # Each section's properties are in the w:sectPr of its last paragraph, the last
    # section's at the end of the body; the start type of a section is in its own.
    body, properties = "", [
        section(kind=kind, page_start=start, refs=refs if n == 0 else ())
        for n, (_, kind, start, _) in enumerate(sections)
    ]
    for n, (label, _, _, pages) in enumerate(sections):
        texts = [label] + [f"{label.split(':')[0]}, page {page}" for page in range(2, pages + 1)]
        for i, value in enumerate(texts):
            last = i == len(texts) - 1 and n < len(sections) - 1
            body += page_para(run(value), page_break_before=i > 0,
                              sect=properties[n] if last else None)
    return Doc(
        "E-section-odd",
        "Sections that start on an odd or an even page, after a section that ends on an odd "
        "and on an even page, with page numbers restarted and not: the blank pages Word adds, "
        "whether they count and whether they have the header (header) and footer (page "
        "number)",
        body,
        headers=(header_part("header1.xml", page_para(run("header"))), page_footer()),
        last_section=properties[-1],
    )


def section_odd_first() -> Doc:
    refs = (("headerReference", "default", "header1.xml"),
            ("footerReference", "default", "footer1.xml"))
    body = page_para(run("Section 1: the first section of the document, even page start"),
                     sect=section(kind="evenPage", refs=refs))
    body += page_para(run("Section 2: next page start"))
    return Doc(
        "E-section-odd-first",
        "A first section that starts on an even page: whether Word adds a blank page before "
        "the document",
        body,
        headers=(header_part("header1.xml", page_para(run("header"))), page_footer()),
        last_section=section(),
    )


def section_continuous_headers() -> Doc:
    first = (("headerReference", "default", "header1.xml"),)
    second = (("headerReference", "default", "header2.xml"),)
    body = filler(29, "Section 1: 29 lines, with the header Header A", sect=section(refs=first))
    body += filler(60, "Section 2: a continuous section of 60 lines with the header Header B")
    return Doc(
        "E-section-continuous-headers",
        "A continuous section with a header of its own that starts in the middle of page 1 "
        "and runs onto page 2: from which page its header applies",
        body,
        headers=(header_part("header1.xml", page_para(run("Header A"))),
                 header_part("header2.xml", page_para(run("Header B")))),
        last_section=section(kind="continuous", refs=second),
    )


def section_next_column() -> Doc:
    body = page_para(run("Section 1: one column"), sect=section())
    body += page_para(run("Section 2: a next column start in a section of one column"))
    return Doc(
        "E-section-next-column",
        "A section that starts in the next column (w:type nextColumn) after a section of one "
        "column: whether it starts a new page",
        body,
        last_section=section(kind="nextColumn"),
    )


def keeplines_long() -> Doc:
    body = filler(29, "29 lines before the paragraph")
    body += filler(80, "a keep-lines paragraph of 80 lines, longer than a page", keep_lines=True)
    return Doc(
        "E-keeplines-long",
        "A paragraph with keep lines together (w:keepLines) longer than a page, starting in "
        "the middle of a page: whether it moves to the next page before it is split",
        body,
    )


def keepnext_chain() -> Doc:
    body = filler(55, "Case 01: 55 lines, then a keep-with-next chain of 4 that fits a page")
    body += one_liners("Case 01 chain", 3, keep_next=True) + page_para(run("Case 01 chain 4"))
    body += filler(30, "Case 02: 30 lines, then a keep-with-next chain of 70 lines",
                   page_break_before=True)
    body += one_liners("Case 02 chain", 69, keep_next=True) + page_para(run("Case 02 chain 70"))
    body += filler(54, "Case 03: 54 lines, then a chain of 3 that ends at a next page section "
                   "break", page_break_before=True)
    # A section's start type (w:type) is in its own w:sectPr, at its last paragraph, and
    # says how it begins after the section before (ECMA-376 §17.6.22): the type of the break
    # after Case 03's chain is in the w:sectPr after Case 04's chain, and that of the break
    # after Case 04's chain in the last section's.
    body += one_liners("Case 03 chain", 2, keep_next=True)
    body += page_para(run("Case 03 chain 3"), keep_next=True, sect=section())
    body += page_para(run("Case 03: the first paragraph of the next section"))
    body += filler(55, "Case 04: 55 lines, then a chain of 2 that ends at a continuous section "
                   "break, then two lines", page_break_before=True)
    body += page_para(run("Case 04 chain 1"), keep_next=True)
    body += page_para(run("Case 04 chain 2"), keep_next=True, sect=section(kind="nextPage"))
    body += page_para(lines(["Case 04: two lines after the", "continuous section break"]))
    body += filler(54, "Case 05: 54 lines, then a chain of 3 before a paragraph with page break "
                   "before", page_break_before=True)
    body += one_liners("Case 05 chain", 3, keep_next=True)
    body += page_para(run("Case 05: page break before"), page_break_before=True)
    return Doc(
        "E-keepnext-chain",
        "Keep-with-next chains near the end of a page: one that fits a page, one longer than "
        "a page, one that ends at a next page and one at a continuous section break, one "
        "before a paragraph with page break before",
        body,
        last_section=section(kind="continuous"),
    )


def page_break_before_top() -> Doc:
    body = page_para(run("Case 01: page break before, on the first paragraph of the document"),
                     page_break_before=True)
    body += filler(LINES_PER_PAGE - 1, "57 lines, which fill the rest of the page")
    body += page_para(run("Case 02: page break before, on a paragraph that starts a page by "
                          "flowing"), page_break_before=True)
    return Doc(
        "E-page-break-before-top",
        "Page break before (w:pageBreakBefore) on the first paragraph of the document, and on "
        "a paragraph that starts a page anyway: whether Word adds an empty page",
        body,
    )


SHADE = "D9D9D9"


def para_shading() -> Doc:
    text = "shaded text that runs over several lines of one paragraph, " * 9
    cases = [
        ("a hanging first line (left 72 pt, hanging 36 pt)",
         {"ind": {"left": 1440, "hanging": 720}}),
        ("negative indents (left and right -18 pt)", {"ind": {"left": -360, "right": -360}}),
        ("12 pt before and after", {"space": spacing(before=12, after=12, line=("exact", 12))}),
        ("the first of two shaded paragraphs in a row", {}),
        ("the second of two shaded paragraphs in a row", {}),
    ]
    # An unshaded paragraph after each of the first three cases keeps them apart; Cases 04
    # and 05 touch.
    body = "".join(
        page_para(run(f"Case {n:02d}: {label}: ") + run(text), shading=SHADE, **props)
        + (page_para(run("not shaded")) if n <= 3 else "")
        for n, (label, props) in enumerate(cases, 1)
    )
    # Ten lines that start on line 54 of a page, after 53: the paragraph splits 5 and 5.
    body += filler(LINES_PER_PAGE - 5, "lines before the next case", page_break_before=True)
    body += filler(10, "Case 06: a shaded paragraph of 10 lines that starts on line 54",
                   shading=SHADE)
    return Doc(
        "E-para-shading",
        "The extent of paragraph shading: with a hanging first line, with negative indents, "
        "with space before and after, in two shaded paragraphs in a row, and in a paragraph "
        "split over two pages",
        body,
    )


def tall(kind: str, count: int) -> str:
    return page_para(lines([f"{kind} line {n}" for n in range(1, count + 1)]))


HEADER_REFS = (("headerReference", "default", "header1.xml"),
               ("footerReference", "default", "footer1.xml"))


def header_tall() -> Doc:
    return Doc(
        "E-header-tall",
        "A header of 8 lines, taller than the top margin, and a footer of 8 lines, taller "
        "than the bottom margin: where the body starts and ends",
        filler(70, "the body: 70 lines"),
        headers=(header_part("header1.xml", tall("header", 8)),
                 header_part("footer1.xml", tall("footer", 8))),
        last_section=section(refs=HEADER_REFS),
    )


def header_space_after() -> Doc:
    # 35.4 pt from the edge, two lines of 12 pt: 59.4 pt, inside the 72 pt margin; 83.4 pt
    # with the 24 pt after, past it.
    header = page_para(run("header line 1")) + page_para(
        run("header line 2, with 24 pt after"), space=spacing(after=24, line=("exact", 12))
    )
    return Doc(
        "E-header-space-after",
        "A header of two lines whose last paragraph has 24 pt after, taller with it than the "
        "top margin: whether the space after counts toward the header's height",
        filler(70, "the body: 70 lines"),
        headers=(header_part("header1.xml", header),),
        last_section=section(refs=(HEADER_REFS[0],)),
    )


def header_negative_margin() -> Doc:
    return Doc(
        "E-header-negative-margin",
        "Negative top and bottom margins (-72 pt: the body edge stays at 72 pt whatever the "
        "header), with a header and a footer of 8 lines each",
        filler(70, "the body: 70 lines"),
        headers=(header_part("header1.xml", tall("header", 8)),
                 header_part("footer1.xml", tall("footer", 8))),
        last_section=section(refs=HEADER_REFS, margins=(-MARGIN, -MARGIN)),
    )


# Pages, second batch (#298): the questions the references of the first left open, and the
# cases of #186's comments. Exact 12 pt lines, as in the first batch.


def field(instr: str, result: str = "1", props: str = "") -> str:
    """A simple field (w:fldSimple) whose placeholder result Word replaces when it lays the
    page out; props are the run properties of that result."""
    r_pr = f"<w:rPr>{props}</w:rPr>" if props else ""
    return f'<w:fldSimple w:instr=" {attr(instr)} "><w:r>{r_pr}{text(result)}</w:r></w:fldSimple>'


def complex_field(instr: str, result: str, props: str) -> str:
    """A field of w:fldChar and w:instrText runs, every one of them with these run
    properties, so that the field's code has them too (a language, say)."""
    r_pr = f"<w:rPr>{props}</w:rPr>"
    return (
        f'<w:r>{r_pr}<w:fldChar w:fldCharType="begin"/></w:r>'
        f'<w:r>{r_pr}<w:instrText xml:space="preserve"> {escape(instr)} </w:instrText></w:r>'
        f'<w:r>{r_pr}<w:fldChar w:fldCharType="separate"/></w:r>'
        f"<w:r>{r_pr}{text(result)}</w:r>"
        f'<w:r>{r_pr}<w:fldChar w:fldCharType="end"/></w:r>'
    )


def counting_footer(name: str = "footer1.xml", label: str = "page") -> tuple[str, str]:
    """A footer that says the page's number, the pages of the document and of the section."""
    return header_part(name, page_para(
        run(f"{label} ") + field("PAGE") + run(" of ") + field("NUMPAGES") + run(", ")
        + field("SECTIONPAGES") + run(" in this section")
    ))


def sectioned(sections: list[tuple[list[str], str]]) -> str:
    """Sections of one-line paragraphs, given as (the paragraphs' contents, w:sectPr):
    each section's properties are in its last paragraph, but the last section's, which
    are the document's (Doc.last_section)."""
    body = ""
    for n, (contents, properties) in enumerate(sections):
        last = n == len(sections) - 1
        body += "".join(page_para(c) for c in contents[:-1])
        body += page_para(contents[-1], sect=None if last else properties)
    return body


def section_restart_parity() -> Doc:
    # E-section-odd showed that a section that restarts its numbering with an odd or even
    # start gets no blank page, and that its number went up by one where it had the wrong
    # parity (#301). An even start restarted at 5 after a page numbered 1 tells "restart + 1"
    # (6) from "the restart is ignored" (2); Section 3 continues the numbering after an even
    # number either way, so it gets a blank page; a restart at 0 shows what Word does with
    # 0. The footer counts the document's and the section's pages, so the counts show
    # whether a blank page or a skipped number counts.
    sections = [
        # (label, start type, first page number, page count)
        ("Section 1: one page", None, None, 1),
        ("Section 2: even page start after a section that ends on page 1, page numbers "
         "restarted at 5", "evenPage", 5, 1),
        ("Section 3: even page start after a section that ends on an even page number; two "
         "pages", "evenPage", None, 2),
        ("Section 4: odd page start, page numbers restarted at 0", "oddPage", 0, 1),
        ("Section 5: next page start, page numbers continued", None, None, 1),
    ]
    properties = [
        section(kind=kind, page_start=start, refs=HEADER_REFS if n == 0 else ())
        for n, (_, kind, start, _) in enumerate(sections)
    ]
    body = ""
    for n, (label, _, _, pages) in enumerate(sections):
        texts = [label] + [f"{label.split(':')[0]}, page {page}" for page in range(2, pages + 1)]
        for i, value in enumerate(texts):
            last = i == len(texts) - 1 and n < len(sections) - 1
            body += page_para(run(value), page_break_before=i > 0,
                              sect=properties[n] if last else None)
    return Doc(
        "E-section-restart-parity",
        "Odd and even section starts with page numbers restarted at 5 (after page 1, even "
        "start) and at 0 (odd start), and a blank page before a section that continues the "
        "numbering: the page numbers Word gives, and whether NUMPAGES and SECTIONPAGES in "
        "the footer count blank pages and skipped numbers",
        body,
        headers=(header_part("header1.xml", page_para(run("header"))), counting_footer()),
        last_section=properties[-1],
    )


def section_continuous_title() -> Doc:
    # E-section-continuous-headers showed that a continuous section's headers apply from
    # its first page of its own (#186). With a title page (w:titlePg), is that page its
    # first page, with the first-page header? And SECTIONPAGES: does the page where the
    # continuous section starts count toward the section before?
    first = (("headerReference", "default", "header1.xml"),
             ("footerReference", "default", "footer1.xml"))
    second = (("headerReference", "default", "header2.xml"),
              ("headerReference", "first", "header3.xml"),
              ("footerReference", "default", "footer2.xml"),
              ("footerReference", "first", "footer3.xml"))
    body = filler(29, "Section 1: 29 lines, with Header A and Footer A", sect=section(refs=first))
    body += filler(100, "Section 2: a continuous section of 100 lines with a title page, with "
                   "Header B and Footer B, and First header B and First footer B")
    return Doc(
        "E-section-continuous-title",
        "A continuous section with a title page (w:titlePg) that starts in the middle of page "
        "1 and runs onto pages 2 and 3: which header and footer each page takes, and whether "
        "SECTIONPAGES counts page 1 toward the section before",
        body,
        headers=(
            header_part("header1.xml", page_para(run("Header A"))),
            counting_footer("footer1.xml", "Footer A, page"),
            header_part("header2.xml", page_para(run("Header B"))),
            header_part("header3.xml", page_para(run("First header B"))),
            counting_footer("footer2.xml", "Footer B, page"),
            counting_footer("footer3.xml", "First footer B, page"),
        ),
        last_section=section(kind="continuous", refs=second, title_page=True),
    )


def keepnext_break() -> Doc:
    # #186: the layout takes the lines after a page break to start a page whatever the keep
    # rules say, so a paragraph kept with the next that holds a page break is not moved, and
    # is split when the paragraph after it does not fit. Each label fits one line, so that
    # the line counts are exact; widow control is off, so that only the keep rules decide.
    off = {"widow_control": False}
    cases = [
        # (lines before, lines after the break, a heading whose first run is the break)
        (56, 6, False),
        (20, 56, False),
        (56, None, True),
    ]
    body = ""
    for n, (before, after, heading) in enumerate(cases, 1):
        what = "a heading after a page break" if heading else "a paragraph with a page break"
        body += filler(before, f"Case {n:02d}: {before} lines, then {what}, kept with the next",
                       page_break_before=n > 1, **off)
        if heading:
            kept = page_break_run() + run(f"Case {n:02d} heading")
        else:
            kept = (run(f"Case {n:02d} kept: A") + page_break_run()
                    + lines([f"Case {n:02d} kept, line {k}" for k in range(1, after + 1)]))
        body += page_para(kept, keep_next=True, **off)
        body += page_para(lines([f"Case {n:02d} together, line {k}" for k in range(1, 4)]),
                          keep_lines=True, **off)
    return Doc(
        "E-keepnext-break",
        "Keep with next on a paragraph that holds a page break, followed by a paragraph of 3 "
        "lines kept together: 56 lines, then the kept paragraph's first line, its break and 6 "
        "lines, which with the 3 fit the page; 20 lines, then a break and 56 lines, after "
        "which the 3 do not fit; and a heading whose first run is a page break; without widow "
        "control",
        body,
    )


def header_no_room() -> Doc:
    # 35.4 pt from each edge, 33 lines of 12 pt each: the header ends at 431.4 pt and the
    # footer starts at 410.5 pt, so they overlap and leave the body no room (#186).
    return Doc(
        "E-header-no-room",
        "A header and a footer of 33 lines each, which together leave the body no room on "
        "the page: where Word puts the body and how many pages it makes",
        filler(10, "the body: 10 lines"),
        headers=(header_part("header1.xml", tall("header", 33)),
                 header_part("footer1.xml", tall("footer", 33))),
        last_section=section(refs=HEADER_REFS),
    )


def header_taller_than_page() -> Doc:
    # 80 lines of 12 pt, 960 pt, taller than the 841.9 pt page (#186).
    return Doc(
        "E-header-taller-than-page",
        "A header of 80 lines, taller than the whole page: how much of it Word draws, where "
        "the body goes and how many pages it makes",
        filler(10, "the body: 10 lines"),
        headers=(header_part("header1.xml", tall("header", 80)),),
        last_section=section(refs=(HEADER_REFS[0],)),
    )


def header_space_before() -> Doc:
    # E-header-space-after showed that a header's last space after counts toward its height
    # (#186). 35.4 pt from the edge, 24 pt before and two lines: 83.4 pt with the space
    # before, past the 72 pt margin, and 59.4 pt without it, inside.
    header = page_para(
        run("header line 1, with 24 pt before"), space=spacing(before=24, line=("exact", 12))
    ) + page_para(run("header line 2"))
    return Doc(
        "E-header-space-before",
        "A header of two lines whose first paragraph has 24 pt before, taller with it than "
        "the top margin: whether the space before counts toward the header's height",
        filler(70, "the body: 70 lines"),
        headers=(header_part("header1.xml", header),),
        last_section=section(refs=(HEADER_REFS[0],)),
    )


# The heights of the first line of each case of E-footer-tall-bottom: the 53rd line of the
# page ends at 707 to 720 pt, over the whole range E-header-tall leaves open.
FOOTER_FIRST_LINES = list(range(11, 25))


def footer_tall_bottom() -> Doc:
    # E-header-tall bounds the body's bottom under a footer of 8 lines between 707.4 and
    # 719.4 pt. Here each case starts a page with one line of 11 to 24 pt, then 52 lines of
    # 12 pt: whether the 53rd line still fits places the bottom to 1 pt. Widow control
    # is off, so a line that does not fit goes to the next page alone.
    body = ""
    for n, first in enumerate(FOOTER_FIRST_LINES, 1):
        label = f"Case {n:02d}: a first line of {first} pt, then 52 lines of 12 pt"
        body += para(run(label), space=spacing(line=("exact", first)), widow_control=False,
                     page_break_before=n > 1)
        body += page_para(lines([f"Case {n:02d}, line {k}" for k in range(2, 54)]),
                          widow_control=False)
    return Doc(
        "E-footer-tall-bottom",
        "A footer of 8 lines, taller than the bottom margin, and pages whose first line is "
        "11 to 24 pt high, then 52 lines of 12 pt: where the body ends, to 1 pt",
        body,
        headers=(header_part("footer1.xml", tall("footer", 8)),),
        last_section=section(refs=(HEADER_REFS[1],)),
    )


def paragraph_borders(space: int = 4, sides: tuple[str, ...] = ("top", "left", "bottom", "right")
                      ) -> str:
    """A w:pBdr of single 0.5 pt lines on these sides, space points from the text."""
    lines_xml = "".join(
        f'<w:{side} w:val="single" w:sz="4" w:space="{space}" w:color="000000"/>'
        for side in sides
    )
    return f"<w:pBdr>{lines_xml}</w:pBdr>"


def para_shading_borders() -> Doc:
    # E-para-shading showed the fill about 1.5 pt wider than the indents on each side, and
    # shaded paragraphs without space between them as one band (#298). With borders, does
    # the fill reach the border lines? And is the space between two shaded paragraphs
    # shaded?
    text = "shaded text that runs over several lines of one paragraph, " * 5
    apart = page_para(run("not shaded"))
    cases = [
        ("a box border 4 pt from the text", {"borders": paragraph_borders(4)}, True),
        ("a box border 0 pt from the text", {"borders": paragraph_borders(0)}, True),
        ("a left border only, 4 pt from the text",
         {"borders": paragraph_borders(4, ("left",))}, True),
        ("the first of two shaded paragraphs, with 12 pt after",
         {"space": spacing(after=12, line=("exact", 12))}, False),
        ("the second of two shaded paragraphs, with 12 pt before",
         {"space": spacing(before=12, line=("exact", 12))}, True),
        ("the first of two shaded paragraphs in a row with the same box border",
         {"borders": paragraph_borders(4)}, False),
        ("the second of two shaded paragraphs in a row with the same box border",
         {"borders": paragraph_borders(4)}, True),
    ]
    body = "".join(
        page_para(run(f"Case {n:02d}: {label}: ") + run(text), shading=SHADE, **props)
        + (apart if separate else "")
        for n, (label, props, separate) in enumerate(cases, 1)
    )
    return Doc(
        "E-para-shading-borders",
        "Paragraph shading with a box border 4 and 0 pt from the text and with a left border "
        "only, two shaded paragraphs with 24 pt between them, and two in a row with the same "
        "box border: how far the fill reaches",
        body,
    )


# The general formatting switches (\*) for numbers (ECMA-376 §17.16.4.3).
NUMBER_SWITCHES = [
    "Arabic", "ArabicDash", "ALPHABETIC", "alphabetic", "ROMAN", "roman", "Ordinal",
    "CardText", "OrdText", "Hex", "DollarText",
]
# The first page numbers of E-number-formats: 0, letters of two and three (27, 53) and of 65
# (1665) characters, and Roman numerals of 4000 and above.
NUMBER_STARTS = [0, 27, 53, 1665, 4000, 4999]
GERMAN = '<w:lang w:val="de-DE"/>'


def number_formats() -> Doc:
    # #186: the layout writes 0 as decimal, Roman thousands as repeated M, letters capped at
    # 64, ordinals with English suffixes, and nothing for a Chicago number past 116 (MS-OI29500
    # 2.1.548 k). Each case is a section of one page whose numbers start where its label
    # says; PAGE shows its number in every format.
    sections = []
    for n, start in enumerate(NUMBER_STARTS, 1):
        contents = [run(f"Case {n:02d}: page numbers restarted at {start}")]
        contents += [run(f"PAGE \\* {switch}: ") + field(f"PAGE \\* {switch}")
                     for switch in NUMBER_SWITCHES]
        if start == 27:
            contents += [run(f"PAGE \\* {switch} in German: ")
                         + complex_field(f"PAGE \\* {switch}", "1", GERMAN)
                         for switch in ("Ordinal", "OrdText", "CardText")]
        sections.append((contents, section(page_start=start)))
    n = len(NUMBER_STARTS)
    for k, start in enumerate((116, 117), n + 1):
        contents = [run(f"Case {k:02d}: Chicago page numbers restarted at {start}"),
                    run("PAGE: ") + field("PAGE"),
                    run("PAGE \\* Arabic: ") + field("PAGE \\* Arabic")]
        sections.append((contents, section(page_start=start, page_format="chicago")))
    contents = [run(f"Case {n + 3:02d}: the number of pages")]
    contents += [run(f"NUMPAGES \\* {switch}: ") + field(f"NUMPAGES \\* {switch}")
                 for switch in ("Arabic", "ROMAN", "alphabetic", "CardText")]
    sections.append((contents, section()))
    return Doc(
        "E-number-formats",
        "PAGE fields in the eleven number formats of the \\* switch (Arabic to DollarText) at "
        "page numbers 0, 27, 53, 1665, 4000 and 4999, ordinals and numbers in words in German, "
        "Chicago page numbers at 116 and 117, and NUMPAGES in four formats",
        sectioned(sections),
        last_section=sections[-1][1],
    )


def bold_missing() -> Doc:
    # #186: bold in a family without a Bold face, which the layout draws by stroking the
    # outlines 1/30 of the size wide. Lucida Console and Impact come with Windows with a
    # Regular face only. The label is in Calibri, the sample in a run of its own.
    bold, italic = "<w:b/><w:bCs/>", "<w:i/><w:iCs/>"
    samples = [(24, "regular", "")] + [(size, "bold", bold) for size in (8, 11, 24, 48)] + [
        (24, "italic", italic), (24, "bold italic", bold + italic)]
    body, n = "", 0
    for font in ("Lucida Console", "Impact"):
        for size, label, toggles in samples:
            n += 1
            body += para(run(f"Case {n:02d}: {font} {size} pt {label}: ")
                         + run("Hamburgefonts", font, size, toggles))
    return Doc(
        "E-bold-missing",
        "Bold, italic and bold italic in families without those faces, Lucida Console and "
        "Impact, at 8 to 48 pt: how Word draws the bold it makes up (stroke width) and the "
        "italic (slant)",
        body,
    )


def soft_hyphen_font() -> Doc:
    # #186: the layout keeps a soft hyphen in the run of the character before it, so a line
    # that ends there shows a hyphen in that character's face and size. Here the soft hyphen
    # has a font and size of its own, Noto Sans 20 pt; and a w:sym of Noto Sans, not a symbol
    # font, whose code F0AD stands for U+00AD. In a paragraph 150 pt wide, the word of two
    # halves (155 pt in Calibri) can break only at it; in a full-width paragraph it does not.
    half = "Hamburgefontsiv"
    big = rpr("Noto Sans", 20)
    soft = f"<w:r>{big}<w:softHyphen/></w:r>"
    symbol = '<w:r><w:sym w:font="Noto Sans" w:char="F0AD"/></w:r>'
    cases = [
        ("a soft hyphen in Noto Sans 20 pt between two halves in Calibri, at the end of a line",
         soft, NARROW),
        ("the same in the middle of a line", soft, None),
        ("a w:sym of Noto Sans F0AD between two halves in Calibri, at the end of a line",
         symbol, NARROW),
        ("the same in the middle of a line", symbol, None),
    ]
    body = ""
    for n, (label, middle, ind) in enumerate(cases, 1):
        body += para(run(f"Case {n:02d}: {label}:"))
        body += para(run(half) + middle + run(half), ind=ind)
    return Doc(
        "E-soft-hyphen-font",
        "A soft hyphen in another font and size than the letters before it, and a w:sym "
        "standing for one, at the end of a line and in the middle of one: whether Word breaks "
        "there and in which font and size it draws the hyphen",
        body,
    )


# Lines and drawing, second batch (#298): what the references of E-underline, E-superscript,
# E-auto-color, E-highlight, E-underline-trailspace and E-tab-margin left open.
SIZE_24 = '<w:sz w:val="48"/><w:szCs w:val="48"/>'
SUPERSCRIPT = '<w:vertAlign w:val="superscript"/>'


def underline_24() -> Doc:
    # E-underline measured every kind at 11 pt only: do the dash lengths, the thick and
    # double geometry and the wave scale with the size? It also showed one line under a
    # superscript in a word; here runs of two sizes, and a superscript with no underlined
    # text next to it.
    single = underline_props("single")
    body = "".join(
        labelled(n, f"underline {kind} at 24 pt",
                 styled_run("underlined", SIZE_24 + underline_props(kind)))
        for n, kind in enumerate(UNDERLINES, 1)
    )
    n = len(UNDERLINES)
    body += labelled(n + 1, "single across runs of 11, 24 and 11 pt",
                     styled_run("small ", single), styled_run("LARGE", SIZE_24 + single),
                     styled_run(" small", single))
    body += labelled(n + 2, "single under a superscript whose neighbours are not underlined",
                     styled_run("base ", ""), styled_run("123", single + SUPERSCRIPT),
                     styled_run(" base", ""))
    body += labelled(n + 3, "double across runs of 11 and 24 pt",
                     styled_run("small ", underline_props("double")),
                     styled_run("LARGE", SIZE_24 + underline_props("double")))
    return Doc(
        "E-underline-24",
        "Every kind of underline at 24 pt, a single and a double underline across runs of "
        "11 and 24 pt, and an underlined superscript whose neighbours are not underlined",
        body,
    )


SCRIPT_SIZES = [8, 9, 10, 12, 16, 20, 36, 48]


def superscript_sizes() -> Doc:
    # E-superscript gave the size (65 % rounded to a half point) and the shifts at 11 and
    # 24 pt only; the subscript's drop fits no simple rule yet.
    cases = []
    for size in SCRIPT_SIZES:
        hp = half_points(size)
        size_props = f'<w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/>'
        for kind in ("superscript", "subscript"):
            cases.append((f"{kind} at {size} pt", size_props, kind))
    body = "".join(
        labelled(n, label, styled_run("Base", props),
                 styled_run("123", props + f'<w:vertAlign w:val="{kind}"/>'))
        for n, (label, props, kind) in enumerate(cases, 1)
    )
    return Doc(
        "E-superscript-sizes",
        "The size and the baseline shift of superscript and subscript text at 8, 9, 10, 12, "
        "16, 20, 36 and 48 pt",
        body,
    )


# Run shading between the colours where E-auto-color's text stayed black (404040, 4D4D4D)
# and turned white (333333): greys from 343434 to 3F3F3F, and a dark red that the two luma
# formulas the reference left (Rec. 601 and Rec. 709) put on either side.
AUTO_COLOR_THRESHOLD_FILLS = [f"{v:02X}" * 3 for v in range(0x34, 0x40)] + ["E00000"]


def auto_color_threshold() -> Doc:
    body, n = "", 0
    for fill in AUTO_COLOR_THRESHOLD_FILLS:
        n += 1
        shade = f'<w:shd w:val="clear" w:color="auto" w:fill="{fill}"/>'
        body += labelled(n, f"run shading {fill}", styled_run("automatic colour", shade))
    # E-bar-tab's bar was black on 404040, where text stays black too.
    two_lines = "two lines of text in one paragraph with a bar tab at 144 pt, " * 2
    for fill in ("333333", "000000"):
        n += 1
        body += labelled(n, f"a bar tab on paragraph shading {fill}", styled_run(two_lines, ""),
                         tabs=[("bar", 2880)], shading=fill)
    return Doc(
        "E-auto-color-threshold",
        "Text in the automatic colour on run shading of greys from 343434 to 3F3F3F and of "
        "E00000, and bar tabs on paragraph shading of 333333 and 000000: where Word turns "
        "text white, and whether the bar follows",
        body,
    )


def highlight_tall() -> Doc:
    # E-highlight showed the highlight filling the line box of single spacing, of a raised
    # run and of an exact line; here lines taller than the font.
    cases = [
        ("highlighted, 1.5 lines spacing", {"space": spacing(line=("auto", 360))}),
        ("highlighted, double spacing", {"space": spacing(line=("auto", 480))}),
        ("highlighted, at least 24 pt spacing", {"space": spacing(line=("atLeast", 24))}),
        ("highlighted, exact 24 pt spacing", {"space": spacing(line=("exact", 24))}),
    ]
    body = "".join(
        labelled(n, label, styled_run("highlighted text", HIGHLIGHT), **props)
        for n, (label, props) in enumerate(cases, 1)
    )
    body += labelled(len(cases) + 1, "highlighted 11 pt text on a line with a 24 pt run",
                     styled_run("highlighted text", HIGHLIGHT), styled_run(" LARGE", SIZE_24))
    return Doc(
        "E-highlight-tall",
        "Highlighted text in lines taller than its font: 1.5 lines, double, at least 24 pt "
        "and exact 24 pt spacing, and next to a 24 pt run",
        body,
    )


# The number of spaces after five underlined words, and where they end in Calibri 11 pt
# (the test measures it with Carlito, its metric twin).
TRAILING_SPACES = [
    (75, "11 pt before the right margin"),
    (84, "11 pt past the right margin"),
    (96, "41 pt past the right margin"),
    (120, "101 pt past the right margin, 29 pt past the edge of the page"),
]


def underline_trailspace_margin() -> Doc:
    # E-underline-trailspace showed underlined trailing spaces up to the paragraph mark on
    # left-aligned lines, and not past the margin on justified ones. Here left-aligned
    # lines whose trailing spaces end before the margin, past it and past the edge of the
    # page: five words of 10 letters, the spaces, and a word too wide to follow them on
    # the line. The label has a paragraph of its own, so the sample starts its line.
    single = underline_props("single")
    body = ""
    for n, (count, where) in enumerate(TRAILING_SPACES, 1):
        body += para(run(f"Case {n:02d}: 5 underlined words, {count} spaces and an underlined "
                         f"word, left aligned; in Calibri 11 pt the spaces end {where}:"))
        body += para(styled_run(" ".join(["underlined"] * 5) + " " * count + "underlined",
                                single))
    return Doc(
        "E-underline-trailspace-margin",
        "Underlined trailing spaces that end before the right margin, past it and past the "
        "edge of the page on left-aligned lines, with the w:compat setting ulTrailSpace: "
        "whether the underline stops at the margin or the edge of the page",
        body,
        compat_flags=("ulTrailSpace",),
    )


def tab_margin_alone(mode: int) -> Doc:
    # E-tab-margin showed that Word puts a tab whose left stop lies past the margin on a
    # line of its own. Where does that tab end? An underline and a leader show its extent.
    in_margin, past_edge = TEXT_W + 360, PAGE_W - MARGIN + 360
    single = underline_props("single")
    cases = [
        ("a left stop 18 pt into the right margin, the tab underlined", in_margin, single, None),
        ("a left stop 18 pt past the right edge of the page, the tab underlined", past_edge,
         single, None),
        ("a left stop 18 pt into the right margin, with a dot leader", in_margin, "", "dot"),
    ]
    body = ""
    for n, (label, pos, props, leader) in enumerate(cases, 1):
        stop = ("left", pos, leader) if leader else ("left", pos)
        body += para(run(f"Case {n:02d}: {label}:"))
        body += para(styled_run("before", "") + tab_run(props) + styled_run("after", ""),
                     tabs=[stop])
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-tab-margin-alone{suffix}",
        "A tab whose left stop lies in the right margin or past the edge of the page, which "
        f"Word puts on a line of its own, in compatibility mode {mode}: where that tab ends, "
        "shown by its underline and by a dot leader",
        body,
        mode=mode,
    )


def list_label_height() -> Doc:
    # E-list-label-format showed a 20 pt label on 11 pt text raising the line by its ascent
    # only, and a mark's character style giving the label its size but not its underline.
    underline = '<w:u w:val="single"/>'
    cases = [
        ("level 20 pt, mark 11 pt", {}, label_level(SIZE_20), ""),
        ("level 20 pt, mark 20 pt", {"mark": SIZE_20}, label_level(SIZE_20), ""),
        ("level without a size, mark 20 pt", {"mark": SIZE_20}, label_level(), ""),
        ("level without an underline, mark underlined", {"mark": underline}, label_level(), ""),
    ]
    numbering, body = label_lists(cases)
    n = len(cases)
    body += para(run(f"Case {n + 1:02d}: no list, mark 20 pt"), mark=SIZE_20)
    body += para(run(f"Case {n + 2:02d}: no list, mark 11 pt"))
    return Doc(
        "E-list-label-height",
        "The line height of list items whose label is larger than their text: a 20 pt label "
        "with an 11 pt and with a 20 pt mark, a label sized by the mark alone, and a 20 pt "
        "mark without a list; and whether a mark's direct underline reaches the label",
        body,
        numbering=numbering,
    )


# Table styles, second batch (#298 and #172's comments).
def table_style_size_defaults(mode: int, normal_jc: str = "left") -> Doc:
    # E-table-style-size-11pt* could not test [MS-DOCX] 2.3.1: Word treats Normal's 11 pt,
    # equal to the document defaults, and its w:jc left, equal to the default, as not set.
    # Here the defaults are 12 pt and right-aligned, and Normal sets the two values the
    # setting is about, 11 pt and left: off, they leave the table style's 14 pt and its
    # centring alone; on, they override them. With Normal right-aligned instead, over
    # defaults that leave the alignment out, the control: off, right is not left, so it
    # overrides the centring.
    big = table_style(
        "Big", [],
        whole='<w:pPr><w:jc w:val="center"/></w:pPr>'
        '<w:rPr><w:sz w:val="28"/><w:szCs w:val="28"/></w:rPr>',
    )
    said = "on" if mode == 15 else f"not written, in compatibility mode {mode}"
    defaults_jc = "right" if normal_jc == "left" else None
    defaults_said = " and right-aligned" if defaults_jc else ""
    body = table_case(
        1, f"a table in the style Big (14 pt, centred); document defaults 12 pt{defaults_said}, "
        f"Normal 11 pt and {normal_jc}-aligned",
        styled_table("Big", named_cells(2, 2), widths=[TEXT_W // 2] * 2),
    ) + para(run("Case 02: a paragraph after the table, in Normal"))
    suffix = ("" if normal_jc == "left" else f"-{normal_jc}") + ("" if mode == 15 else f"-{mode}")
    return Doc(
        f"E-table-style-defaults-size{suffix}",
        f"Whether a Normal style of 11 pt, aligned {normal_jc}, overrides the 14 pt and the "
        "centring of a table style when the document defaults are 12 pt"
        + (" and aligned right" if defaults_jc else "")
        + f", with the setting overrideTableStyleFontSizeAndJustification {said}",
        body,
        styles=big,
        normal_props=f'<w:pPr><w:jc w:val="{normal_jc}"/></w:pPr>'
        '<w:rPr><w:sz w:val="22"/><w:szCs w:val="22"/></w:rPr>',
        run_default_size=12,
        paragraph_defaults_extra=f'<w:jc w:val="{defaults_jc}"/>' if defaults_jc else "",
        mode=mode,
    )


def table_style_rows_cols() -> Doc:
    # E-table-style-look could not show whether first and last rows or first and last
    # columns win in the corners: its style has corner formats. Nor whether a first row or
    # column whose flag is on but whose format the style lacks still starts the bands after
    # it.
    edges = [c for c in CONDITIONS if c[0] in ("firstRow", "lastRow", "firstCol", "lastCol")]
    styles = "".join([
        table_style("NoCorners", edges),
        table_style("RowBandsOnly", ROW_BANDS, row_band=1),
        table_style("ColBandsOnly", COL_BANDS, col_band=1),
    ])
    even = [TEXT_W // 5] * 5
    body = table_case(
        1, "a style with first and last row and column formats but no corner formats, every "
        "flag on, no bands",
        styled_table("NoCorners", named_cells(5, 5), look_attributes=look(1, 1, 1, 1, 0, 0),
                     widths=even),
    ) + table_case(
        2, "a style with row band formats only; first row flag on, row bands on",
        styled_table("RowBandsOnly", named_cells(6, 3), look_attributes=look(1, 0, 0, 0, 1, 0),
                     widths=[TEXT_W // 3] * 3),
    ) + table_case(
        3, "a style with column band formats only; first column flag on, column bands on",
        styled_table("ColBandsOnly", named_cells(3, 6), look_attributes=look(0, 0, 1, 0, 0, 1),
                     widths=[TEXT_W // 6] * 6),
    ) + table_case(
        # #298: the last row (column) is band 2 if the bands count it, and plain if not.
        4, "a style with row band formats only; last row flag on, row bands on",
        styled_table("RowBandsOnly", named_cells(4, 3), look_attributes=look(0, 1, 0, 0, 1, 0),
                     widths=[TEXT_W // 3] * 3),
    ) + table_case(
        5, "a style with column band formats only; last column flag on, column bands on",
        styled_table("ColBandsOnly", named_cells(3, 4), look_attributes=look(0, 0, 0, 1, 0, 1),
                     widths=[TEXT_W // 4] * 4),
    )
    return Doc(
        "E-table-style-rows-cols",
        "Which format a corner cell takes when the table style has first and last row and "
        "column formats but no corner formats, and whether bands start after a first row or "
        "column, or count a last row or column, whose flag is on but whose format the style "
        "lacks; each format gives a text colour and a grey",
        body,
        styles=styles,
    )


def table_style_header_rows_3(setting: int | None, mode: int = 15) -> Doc:
    # E-table-style-header-rows-on and -off rendered alike: two header rows, both with the
    # first-row format. Here three header rows, a first-row format with a thick bottom
    # border, and a table long enough to repeat its header rows on a second page. Word
    # dropped the 0 from the copy of E-table-style-header-rows-off it exported (#344), so
    # -off may again show the setting on; mode 14, where Word writes no such setting,
    # shows the layout of Word 2010 instead.
    first = [c for c in CONDITIONS if c[0] == "firstRow"][0]
    kind, color, fill = first
    first_row = (
        f'<w:tblStylePr w:type="{kind}"><w:rPr><w:color w:val="{color}"/></w:rPr>'
        '<w:tcPr><w:tcBorders><w:bottom w:val="single" w:sz="24" w:space="0" '
        'w:color="000000"/></w:tcBorders>'
        f'<w:shd w:val="clear" w:color="auto" w:fill="{fill}"/></w:tcPr></w:tblStylePr>'
    )
    # The first-row format goes before the bands, in the order of ST_TblStyleOverrideType.
    head, tail = table_style("ThreeHeaders", ROW_BANDS, row_band=1).split("<w:tblStylePr", 1)
    style_xml = head + first_row + "<w:tblStylePr" + tail
    body = table_case(
        1, "rows 1 to 3 are header rows (w:tblHeader); the style formats its first row with a "
        "3 pt bottom border and bands rows by one; 70 rows, over two pages",
        styled_table("ThreeHeaders", named_cells(70, 3), look_attributes=look(1, 0, 0, 0, 1, 0),
                     widths=[TEXT_W // 3] * 3, header_rows=3),
    )
    if mode == 15:
        said = {1: "on", 0: "off"}[setting]
        name = f"E-table-style-header-rows-3-{said}"
        setting_said = f"with the setting differentiateMultirowTableHeaders {said}"
        values = (("differentiateMultirowTableHeaders", setting),)
    else:
        name = f"E-table-style-header-rows-3-{mode}"
        setting_said = (f"in compatibility mode {mode}, which has no setting "
                        "differentiateMultirowTableHeaders")
        values = ()
    return Doc(
        name,
        "Which of three header rows take the first-row format of their table style, with its "
        "bottom border, on the first page and where they repeat on the second, "
        f"{setting_said}; each format gives a text colour and a grey",
        body,
        styles=style_xml,
        compat_values=values,
        mode=mode,
    )


def format_with_borders(kind: str, borders: str) -> str:
    """A conditional format of CONDITIONS' colours for kind, with these w:tcBorders."""
    color, fill = next((c, f) for k, c, f in CONDITIONS if k == kind)
    return (
        f'<w:tblStylePr w:type="{kind}"><w:rPr><w:color w:val="{color}"/></w:rPr>'
        f"<w:tcPr><w:tcBorders>{borders}</w:tcBorders>"
        f'<w:shd w:val="clear" w:color="auto" w:fill="{fill}"/></w:tcPr></w:tblStylePr>'
    )


def table_style_header_rows_format() -> Doc:
    # #298's comments on #317's choices for header rows that no render shows: whether the
    # header rows make one group for the first-row format's borders, whether each takes the
    # corner formats, whether a header row after a body row takes the first-row format and
    # leaves the bands, and whether header rows are banded when the first-row flag is off.
    borders = (
        '<w:top w:val="double" w:sz="4" w:space="0" w:color="000000"/>'
        '<w:bottom w:val="single" w:sz="24" w:space="0" w:color="000000"/>'
        '<w:insideH w:val="dotted" w:sz="8" w:space="0" w:color="000000"/>'
    )
    # The styles' own borders are single, ½ pt, so double and dotted lines and the 3 pt line
    # can only come from the first-row format.
    head, tail = table_style("HeaderBorders", []).split("</w:style>", 1)
    header_borders = head + format_with_borders("firstRow", borders) + "</w:style>" + tail
    corners = [c for c in CONDITIONS if c[0] in ("firstRow", "firstCol", "lastCol", "neCell",
                                                 "nwCell")]
    first_row = [c for c in CONDITIONS if c[0] == "firstRow"]
    styles = "".join([
        header_borders,
        table_style("HeaderCorners", corners),
        table_style("HeaderBands", first_row + ROW_BANDS, row_band=1),
    ])
    body = table_case(
        1, "rows 1 and 2 are header rows; the style's first-row format has a double top "
        "border, a 3 pt bottom border and a dotted inside border; first row flag on, no bands",
        styled_table("HeaderBorders", named_cells(4, 3), look_attributes=look(1, 0, 0, 0, 0, 0),
                     widths=[TEXT_W // 3] * 3, header_rows=2),
    ) + table_case(
        2, "rows 1 and 2 are header rows; the style has first row, first column, last column "
        "and top corner formats; those three flags on, no bands",
        styled_table("HeaderCorners", named_cells(4, 4), look_attributes=look(1, 0, 1, 1, 0, 0),
                     widths=[TEXT_W // 4] * 4, header_rows=2),
    ) + table_case(
        3, "rows 1 and 3 are header rows, row 2 is not; the style has a first-row format and "
        "bands rows by one; first row flag on, row bands on",
        styled_table("HeaderBands", named_cells(6, 3), look_attributes=look(1, 0, 0, 0, 1, 0),
                     widths=[TEXT_W // 3] * 3, header_rows=(1, 3)),
    ) + table_case(
        4, "rows 1 and 2 are header rows; the style has a first-row format and bands rows by "
        "one; first row flag off, row bands on",
        styled_table("HeaderBands", named_cells(6, 3), look_attributes=look(0, 0, 0, 0, 1, 0),
                     widths=[TEXT_W // 3] * 3, header_rows=2),
    )
    return Doc(
        "E-table-style-header-rows-format",
        "How header rows take the first-row format of their table style: its borders as one "
        "group or row by row, the top corner formats, a header row after a body row, and "
        "header rows with the first row flag off; each format gives a text colour and a grey",
        body,
        styles=styles,
    )


def table_style_two_defaults() -> Doc:
    # #298, from the review of #319: officewright-doc takes the last table style marked
    # w:default, as ECMA-376 Part 1 §17.7.4.17 says and as Word does for paragraph styles
    # (E-default-paragraph-style, -after-normal). Normal Table is marked too, first, as in
    # every document here. Each of the two gives the table a colour and a grey of its own.
    defaults = [("FirstDefault", "C00000", "D9D9D9"), ("SecondDefault", "0070C0", "A6A6A6")]
    styles = "".join(
        table_style(
            style_id, [], whole=f'<w:rPr><w:color w:val="{color}"/></w:rPr>',
            cell=f'<w:tcPr><w:shd w:val="clear" w:color="auto" w:fill="{fill}"/></w:tcPr>',
            default=True,
        )
        for style_id, color, fill in defaults
    )
    body = table_case(
        1, "a table without w:tblStyle; Normal Table, FirstDefault (red text, light grey) and "
        "SecondDefault (blue text, dark grey) are all marked w:default",
        styled_table(None, named_cells(2, 3), widths=[TEXT_W // 3] * 3),
    )
    return Doc(
        "E-table-style-two-defaults",
        "Which table style a table without w:tblStyle takes when three table styles are "
        "marked w:default: Normal Table, then two styles that each give the table a text "
        "colour and a grey",
        body,
        styles=styles,
    )


def cell_margin(side: str, width: int, kind: str) -> str:
    return f'<w:{side} w:w="{width}" w:type="{kind}"/>'


WRAPPING = "text long enough to wrap inside its cell, to show where its lines start and end"


def margined_table(
    tbl_cell_mar: str, cells: list[tuple[str, str]], grid: list[int], style: str = "",
    look_attrs: str = "",
) -> str:
    """A one-row table with fixed layout and single borders, in the table style style (or in
    none), the table's cell margins tbl_cell_mar (a w:tblCellMar, or ""), a w:tblLook of the
    attributes look_attrs when given, and per cell its text and w:tcMar (or "")."""
    sides = ("top", "left", "bottom", "right", "insideH", "insideV")
    tbl_pr = (
        (f'<w:tblStyle w:val="{style}"/>' if style else "")
        + f'<w:tblW w:w="{sum(grid)}" w:type="dxa"/><w:tblInd w:w="0" w:type="dxa"/>'
        "<w:tblBorders>" + "".join(border(s) for s in sides) + "</w:tblBorders>"
        '<w:tblLayout w:type="fixed"/>' + tbl_cell_mar
        + (f"<w:tblLook {look_attrs}/>" if look_attrs else "")
    )
    tcs = "".join(
        f'<w:tc><w:tcPr><w:tcW w:w="{width}" w:type="dxa"/>{tc_mar}</w:tcPr>'
        f"{para(run(value))}</w:tc>"
        for (value, tc_mar), width in zip(cells, grid)
    )
    grid_xml = "".join(f'<w:gridCol w:w="{w}"/>' for w in grid)
    return (f"<w:tbl><w:tblPr>{tbl_pr}</w:tblPr><w:tblGrid>{grid_xml}</w:tblGrid>"
            f"<w:tr>{tcs}</w:tr></w:tbl>")


SIDES = ("top", "left", "bottom", "right")


def table_cell_margins() -> Doc:
    # #172, case 9: a cell's own margins of type pct and auto, which no note settles, and
    # of type nil, which Word ignores (MS-OI29500 §17.4.77(a)), against the table's
    # margins of 5 pt on every side.
    table_mar = "<w:tblCellMar>" + "".join(cell_margin(s, 100, "dxa") for s in SIDES) + (
        "</w:tblCellMar>")
    kinds = [("pct", 500), ("auto", 200), ("nil", 0)]
    cells = [
        (f"cell margins of type {kind}: " + WRAPPING,
         "<w:tcMar>" + "".join(cell_margin(s, width, kind) for s in SIDES) + "</w:tcMar>")
        for kind, width in kinds
    ] + [("no cell margins of its own: " + WRAPPING, "")]
    body = table_case(
        1, "the table's cell margins 5 pt on every side; a cell's own margins of type pct "
        "(w:w 500, 10 %), auto (w:w 200) and nil, and one without",
        margined_table(table_mar, cells, [TEXT_W // 4] * 4),
    )
    return Doc(
        "E-table-cell-margins",
        "A cell's own margins (w:tcMar) of type pct, auto and nil, against the table's margins "
        "of 5 pt: where the text of each cell starts and ends",
        body,
    )


def table_cell_margins_nil() -> Doc:
    # #172, case 10: a table's own margins of type nil, one side per table; the notes on
    # the top and bottom point to Word ignoring nil, those on the start and end do not
    # say. The tables are in a style whose margins are 10 pt on every side, unlike Normal
    # Table's (0 at the top and bottom, 5.4 pt at the start and end), so a side shows 0
    # if Word takes nil as written, and 10 pt if it ignores it.
    margins = "<w:tblCellMar>" + "".join(cell_margin(s, 200, "dxa") for s in SIDES) + (
        "</w:tblCellMar>")
    body = ""
    for n, side in enumerate(SIDES, 1):
        table_mar = f"<w:tblCellMar>{cell_margin(side, 0, 'nil')}</w:tblCellMar>"
        body += table_case(
            n, f"the table's {side} cell margin of type nil; the style Margins10 has 10 pt "
            "on every side",
            margined_table(table_mar, [(WRAPPING, ""), (WRAPPING, "")], [TEXT_W // 2] * 2,
                           style="Margins10"),
        )
    return Doc(
        "E-table-cell-margins-nil",
        "A table's own cell margins (w:tblCellMar) of type nil, one side per table, in a table "
        "style with margins of 10 pt: whether Word ignores them, so that the table style's "
        "margins apply",
        body,
        styles=table_style("Margins10", [], cell_margins=margins),
    )


def floating_table(spec: str) -> str:
    """A one-row table of 200 pt floated by w:tblpPr with only the alignment spec."""
    sides = ("top", "left", "bottom", "right", "insideH", "insideV")
    tbl_pr = (
        f"<w:tblpPr {spec}/>"
        '<w:tblW w:w="4000" w:type="dxa"/>'
        "<w:tblBorders>" + "".join(border(s) for s in sides) + "</w:tblBorders>"
        '<w:tblLayout w:type="fixed"/>'
    )
    return (f"<w:tbl><w:tblPr>{tbl_pr}</w:tblPr><w:tblGrid><w:gridCol w:w=\"4000\"/>"
            "</w:tblGrid><w:tr><w:tc><w:tcPr><w:tcW w:w=\"4000\" w:type=\"dxa\"/></w:tcPr>"
            f"{para(run('the floating table'))}</w:tc></w:tr></w:tbl>")


def table_float_align() -> Doc:
    # #172, case 11: a floating table placed only by an alignment, both distances left
    # out. MS-OI29500 §17.4.57(b) says Word ignores a w:tblpPr whose distances are 0, whose
    # horizontal anchor is the text and whose vertical anchor is not.
    text = "Text around the floating table. " * 30
    body = ""
    for n, (label, spec) in enumerate([
        ("a table with only w:tblpYSpec bottom", 'w:tblpYSpec="bottom"'),
        ("a table with only w:tblpXSpec center", 'w:tblpXSpec="center"'),
    ], 1):
        body += para(run(f"Case {n:02d}: {label}, then text around it"),
                     page_break_before=n > 1)
        body += floating_table(spec) + para(run(text))
    return Doc(
        "E-table-float-align",
        "Floating tables (w:tblpPr) placed only by an alignment, bottom or centre, with both "
        "distances left out: whether Word floats them and where, or keeps them in the text",
        body,
    )


def bold_italic_missing() -> Doc:
    # #245: E-italic-missing showed italic text in a family without an Italic face drawn
    # with Regular, slanted. Bold italic in a family without a Bold Italic face could take
    # Bold, slanted, or Italic, emboldened. Garamond, which comes with Office, has Regular,
    # Italic and Bold faces only; Liberation Sans, installed complete, shows each face as it
    # is. The label is in Calibri, the sample in a run of its own.
    bold, italic = "<w:b/><w:bCs/>", "<w:i/><w:iCs/>"
    body, n = "", 0
    for font in ("Garamond", "Liberation Sans"):
        for size in (11, 20):
            for label, toggles in (("regular", ""), ("italic", italic), ("bold", bold),
                                   ("bold italic", bold + italic)):
                n += 1
                body += para(run(f"Case {n:02d}: {font} {size} pt {label}: ")
                             + run("Hamburgefonts gjpqy", font, size, toggles))
    return Doc(
        "E-bold-italic-missing",
        "Bold italic text in a family without a Bold Italic face (#245): Garamond, installed "
        "with Regular, Italic and Bold only, and Liberation Sans, installed complete, at 11 "
        "and 20 pt in regular, italic, bold and bold italic",
        body,
    )


def linked_levels(
    fmt: str, templates: list[str], style_id: str, named_by: int = 2
) -> list[str]:
    """Levels of a list with these templates, each indented further than the one before, so
    the label and the indent show the level; level named_by names the paragraph style."""
    return [
        level(ilvl, fmt, template, left=720 * (ilvl + 1), hanging=360,
              p_style=style_id if ilvl == named_by else None)
        for ilvl, template in enumerate(templates)
    ]


def list_level_linked_no_level() -> Doc:
    # #293: a paragraph style that writes a list but no level, which level 2 of that list
    # names with its w:pStyle. ECMA-376 §17.9.23 gives the paragraph the level that names
    # its style; E-list-level-inherit's case 04 showed that a level the style writes comes
    # first, and its case 05 a style without a level that no level names. Its comments add
    # a style that writes level 9, past the last level (MS-OI29500 §17.9.3(a) lets Word
    # read up to 255), and a style that inherits level 0 from the style it is based on.
    # Each list has a style of its own; the labels of the levels differ, so the label
    # shows the level.
    numbering = (
        abstract_num(0, "5C3A0031", linked_levels("lowerLetter", ["%1)", "(%2)", "[%3]"],
                                                  "LinkedNoLevel"))
        + abstract_num(1, "5C3A0032", linked_levels(
            "lowerRoman", [f"L{ilvl}-%{ilvl + 1}" for ilvl in range(9)], "LinkedLevel9"))
        + abstract_num(2, "5C3A0033", linked_levels("upperLetter", ["%1)", "(%2)", "[%3]"],
                                                  "LinkedBasedOn"))
        + num(1, 0) + num(2, 1) + num(3, 2)
    )
    styles = "".join([
        para_style("LinkedNoLevel", '<w:numPr><w:numId w:val="1"/></w:numPr>'),
        para_style("LinkedLevel9", '<w:numPr><w:ilvl w:val="9"/><w:numId w:val="2"/></w:numPr>'),
        para_style("LinkedBase", '<w:numPr><w:ilvl w:val="0"/><w:numId w:val="3"/></w:numPr>'),
        # Based on LinkedBase, and nothing of its own.
        '<w:style w:type="paragraph" w:customStyle="1" w:styleId="LinkedBasedOn">'
        '<w:name w:val="LinkedBasedOn"/><w:basedOn w:val="LinkedBase"/></w:style>',
    ])
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), p_style=style)
        for n, (style, label) in enumerate([
            ("LinkedNoLevel",
             "the style LinkedNoLevel gives instance 1 and no level; level 2 names the style"),
            ("LinkedNoLevel", "a second paragraph in the same style"),
            ("LinkedLevel9", "the style LinkedLevel9 gives instance 2 and level 9, past the "
             "last of its nine levels; level 2 names the style"),
            ("LinkedBasedOn", "the style LinkedBasedOn writes nothing and is based on "
             "LinkedBase, which gives instance 3 and level 0; level 2 names LinkedBasedOn"),
        ], 1)
    )
    return Doc(
        "E-list-level-linked-no-level",
        "Which list level a paragraph takes whose style gives a list but no level, when "
        "level 2 of that list names the style (#293): level 2, as ECMA-376 says, or level 0; "
        "and when the style gives level 9, past the last level, or inherits level 0 from the "
        "style it is based on",
        body,
        numbering=numbering,
        styles=styles,
    )


def list_level_linked_defaults() -> Doc:
    # #293's comments: the document defaults give a level to every paragraph, and a style
    # gives a list but no level, which level 2 of the list names. Word may take the level of
    # the defaults, as a level the style hierarchy writes, the level that names the style,
    # or level 0. The defaults give level 1, not the comment's 0, so the label tells the
    # three apart. A document of its own, since the defaults reach every paragraph.
    numbering = abstract_num(0, "5C3A0034", linked_levels(
        "lowerLetter", ["%1)", "(%2)", "[%3]"], "LinkedDefaults")) + num(1, 0)
    body = para(run("Case 01: the style LinkedDefaults gives instance 1 and no level, the "
                    "document defaults give level 1; level 2 names the style"),
                p_style="LinkedDefaults")
    body += para(run("Case 02: a paragraph in Normal, which has level 1 from the document "
                     "defaults but no list"))
    return Doc(
        "E-list-level-linked-defaults",
        "Which list level a paragraph takes whose style gives a list but no level, when the "
        "document defaults give level 1 and level 2 of the list names the style (#293): the "
        "level of the defaults, the level that names the style, or level 0",
        body,
        numbering=numbering,
        styles=para_style("LinkedDefaults", '<w:numPr><w:numId w:val="1"/></w:numPr>'),
        paragraph_defaults_list='<w:numPr><w:ilvl w:val="1"/></w:numPr>',
    )


# A symbol font: Noto Sans Regular with a Windows symbol character map (U+F020 to U+F0FF),
# written by scripts/make-symbol-font.py into tests/fonts-word/test-symbol/ and installed for
# the user when Word renders the reference. Word treats a character U+0020 to U+00FF in such
# a font as the code U+F000 above it; the cases show that, which slot of w:rFonts Word takes
# for the codes U+F020 to U+F0FF, and what it does with characters the font has no code for.
SYMBOL_FONT = "Officewright Test Symbol"


def symbol_codes(value: str) -> str:
    """The characters of value as the codes of a symbol font, U+F000 above each."""
    return "".join(chr(0xF000 + ord(c)) for c in value)


def slot_run(value: str, slots: dict[str, str], toggles: str = "", size: float = 11) -> str:
    """A run whose w:rFonts gives the fonts of slots (ascii, hAnsi, eastAsia, cs, hint) and
    Liberation Sans in the other three slots."""
    fonts = {slot: "Liberation Sans" for slot in ("ascii", "hAnsi", "eastAsia", "cs")}
    fonts.update(slots)
    attrs = " ".join(f'w:{slot}="{attr(font)}"' for slot, font in fonts.items())
    hp = half_points(size)
    return (
        f'<w:r><w:rPr><w:rFonts {attrs}/>{toggles}<w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/>'
        f"</w:rPr>{text(value)}</w:r>"
    )


def sym(code: str, font: str = SYMBOL_FONT, rpr_xml: str = "") -> str:
    """A w:sym of font with the hexadecimal code, in a run of its own."""
    return f'<w:r>{rpr_xml}<w:sym w:font="{attr(font)}" w:char="{code}"/></w:r>'


def symbol_font() -> Doc:
    letters = "ABC xyz 0123 !?&"
    every = {"ascii": SYMBOL_FONT, "hAnsi": SYMBOL_FONT, "eastAsia": SYMBOL_FONT,
             "cs": SYMBOL_FONT}
    bullet_label = (
        f'<w:rFonts w:ascii="{SYMBOL_FONT}" w:hAnsi="{SYMBOL_FONT}" w:hint="default"/>'
    )
    numbering = (
        abstract_num(0, "5C3A0040", [
            level(0, "bullet", symbol_codes("·"), left=720, hanging=360,
                  label=bullet_label)])
        + abstract_num(1, "5C3A0041", [
            level(0, "bullet", "·", left=720, hanging=360, label=bullet_label)])
        + num(1, 0)
        + num(2, 1)
    )
    size_20 = '<w:sz w:val="40"/><w:szCs w:val="40"/>'
    cases = [
        ("ASCII letters, digits and punctuation in the symbol font, in all four slots",
         slot_run(letters, every)),
        ("the same characters as the codes U+F041 and so on, U+F000 above each",
         slot_run(symbol_codes(letters), every)),
        ("the same characters in Noto Sans, whose glyphs the symbol font has",
         run(letters, "Noto Sans")),
        ("w:sym of the symbol font with the codes F041, F062 and F033",
         sym("F041") + sym("F062") + sym("F033")),
        ("w:sym of the symbol font with the codes 0041, 0062 and 0033",
         sym("0041") + sym("0062") + sym("0033")),
        ("Latin-1 characters U+00C4, U+00E9, U+00DF and U+00B7 in the symbol font",
         slot_run("Äéß·", every)),
        ("characters the symbol font has no code for: Cyrillic, Greek and the euro sign",
         slot_run("Жж Ωω €", every)),
        ("ASCII letters with the symbol font in w:ascii only",
         slot_run("ABC", {"ascii": SYMBOL_FONT})),
        ("ASCII letters with the symbol font in w:hAnsi only",
         slot_run("ABC", {"hAnsi": SYMBOL_FONT})),
        ("the codes U+F041 to U+F043 with the symbol font in w:ascii only",
         slot_run(symbol_codes("ABC"), {"ascii": SYMBOL_FONT})),
        ("the codes U+F041 to U+F043 with the symbol font in w:hAnsi only",
         slot_run(symbol_codes("ABC"), {"hAnsi": SYMBOL_FONT})),
        ("the codes U+F041 to U+F043 with the symbol font in w:eastAsia only, hint eastAsia",
         slot_run(symbol_codes("ABC"), {"eastAsia": SYMBOL_FONT, "hint": "eastAsia"})),
        ("lower-case letters in the symbol font with w:caps",
         slot_run("abc", every, "<w:caps/>")),
        ("lower-case letters in the symbol font with w:smallCaps",
         slot_run("abc", every, "<w:smallCaps/>")),
        ("bold, then italic, in the symbol font, which has neither face",
         slot_run("ABC", every, "<w:b/><w:bCs/>") + slot_run(" ABC", every, "<w:i/><w:iCs/>")),
        ("spaces and a no-break space between letters in the symbol font",
         slot_run("A B  C\u00a0D", every)),
        ("a w:sym of the symbol font, code F0B7, in a run of Liberation Sans 20 pt",
         sym("F0B7", rpr_xml=f'<w:rPr><w:rFonts w:ascii="Liberation Sans" '
             f'w:hAnsi="Liberation Sans"/>{size_20}</w:rPr>')),
        ("the codes U+F0C4, U+F0E9, U+F0DF and U+F0B7, case 06's characters U+F000 above "
         "them, in the symbol font",
         slot_run(symbol_codes("\u00c4\u00e9\u00df\u00b7"), every)),
        ("the codes U+F07F, U+F080 and U+F09F, inside the symbol range but not mapped by the "
         "font, in the symbol font",
         slot_run("\uf07f\uf080\uf09f", every)),
    ]
    body = ""
    for n, (label, sample) in enumerate(cases, 1):
        body += para(run(f"Case {n:02d}: {label}: ", "Liberation Sans") + sample)
    n = len(cases)
    for i, (label, instance) in enumerate((
        ("a list item whose bullet is the code U+F0B7 in the symbol font", 1),
        ("a list item whose bullet is U+00B7 in the symbol font", 2),
    ), n + 1):
        body += para(run(f"Case {i:02d}: {label}", "Liberation Sans"), list_item=(instance, 0))
    n += 2
    for i, size in enumerate((11, 20), n + 1):
        body += para(run(f"Case {i:02d}: five lines in the symbol font at {size} pt, shaded:",
                         "Liberation Sans"))
        body += para(lines([f"{size} pt line {k}: Hamburgefonts gjpqy" for k in range(1, 6)],
                           SYMBOL_FONT, size), shading=GREY)
    # Whether Word breaks lines at the spaces of text in the symbol font (U+0020, which the font
    # draws with the glyph of its code U+F020) and stretches them when the paragraph is
    # justified.
    body += para(run("Case 24: a justified paragraph of words in the symbol font, long enough "
                     "to wrap:", "Liberation Sans"))
    body += para(slot_run(" ".join(["Hamburgefonts gjpqy"] * 12), every), jc="both")
    return Doc(
        "E-symbol-font",
        "Text in a symbol font (Officewright Test Symbol, Noto Sans Regular with a Windows "
        "symbol character map, written by scripts/make-symbol-font.py and installed for the "
        "user): ASCII and Latin-1 characters and their codes U+F000 above them, w:sym with "
        "and without F000, characters the font has no code for and codes of its range it "
        "does not map, the font in one slot of "
        "w:rFonts only, capitals, small capitals, bold and italic it has no face for, spaces, "
        "list bullets, the height of its lines at 11 and 20 pt, and a justified paragraph "
        "that wraps; each case starts with a paragraph that says what it is",
        body,
        numbering=numbering,
    )


# Batch 8 (#409): what the references of #318, #321 and #368 left open.

# Borders of different widths on each side, so that a page shows which one Word draws at a
# split: top 6 pt, bottom 3 pt, between rows 1.5 pt, the vertical ones 0.5 pt; and those of
# a nested table, 4.5, 2.25 and 0.75 pt.
SPLIT_BORDERS = {"top": 48, "left": 4, "bottom": 24, "right": 4, "insideH": 12, "insideV": 4}
INNER_BORDERS = {"top": 36, "left": 4, "bottom": 18, "right": 4, "insideH": 6, "insideV": 4}


def split_case(n: int, label: str, content: str, filler_lines: int) -> str:
    """A case of E-table-split-borders on a page of its own: its label, filler lines so that
    the table starts low on the page, the table and a paragraph after it."""
    return (para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1)
            + numbered_lines(f"Case {n:02d} filler", filler_lines) + content
            + para(run(f"Case {n:02d}: after the table")))


def table_split_borders() -> Doc:
    def split_table(rows: list) -> str:
        return rule_table(rows, EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True,
                          borders=SPLIT_BORDERS)

    long_row = [cell(numbered_lines("Long", 40)), cell(para(run("r3c2"))),
                cell(para(run("r3c3")))]
    first = [row_cells(["r1c1", "r1c2", "r1c3"]), row_cells(["r2c1", "r2c2", "r2c3"])]
    header = [(row_cells([f"Head {r}a", f"Head {r}b", f"Head {r}c"]), "<w:tblHeader/>")
              for r in (1, 2)]
    body_rows = [row_cells([f"Body {r:02d}a", f"Body {r:02d}b", f"Body {r:02d}c"])
                 for r in range(1, 41)]
    inner = rule_table([row_cells([f"Inner {r:02d}a", f"Inner {r:02d}b"]) for r in range(1, 31)],
                       [2000, 2000], tbl_w=(4000, "dxa"), fixed=True, borders=INNER_BORDERS)
    nested = rule_table(
        [[cell(para(run("Outer cell")) + inner + para()), cell(para(run("Outer b")))]],
        [5000, TEXT_W - 5000], tbl_w=(TEXT_W, "dxa"), fixed=True, borders=SPLIT_BORDERS,
    )
    body = "".join([
        split_case(1, "row 3 of 4 holds a cell of 40 lines and crosses the page",
                   split_table(first + [long_row, row_cells(["r4c1", "r4c2", "r4c3"])]), 30),
        split_case(2, "row 3 is the last row, holds a cell of 40 lines and crosses the page",
                   split_table(first + [long_row]), 30),
        split_case(3, "rows 1 and 2 are header rows; 40 body rows cross the page",
                   split_table(header + body_rows), 20),
        split_case(4, "the outer row's first cell holds a nested table of 30 rows (top 4.5, "
                      "bottom 2.25, between rows 0.75 pt) and crosses the page", nested, 30),
    ])
    return Doc(
        "E-table-split-borders",
        "Which border Word draws where a table crosses a page, with borders of different "
        "widths (top 6 pt, bottom 3 pt, between rows 1.5 pt): a split middle row, a split "
        "last row, repeated header rows, and a split row holding a nested table with "
        "borders of its own; each case starts a page",
        body,
    )


# Unbreakable words of three widths, which together are wider than the text.
SHARE_WORDS = (AUTOFIT_WORD, "Supercalifragilisticexpialidocious", "Internationalisation")


def table_autofit_shares() -> Doc:
    auto = width(0, "auto")
    cases = [
        (1, "row 1: a cell spanning three columns (w:gridSpan 3) of 400 pt; row 2: cells of "
            "50, 100 and 150 pt",
         rule_table([[cell(para(run("Spanning three")),
                           width(8000, "dxa") + '<w:gridSpan w:val="3"/>')],
                     [cell(para(run("Fifty")), width(1000, "dxa")),
                      cell(para(run("Hundred")), width(2000, "dxa")),
                      cell(para(run("Hundred fifty")), width(3000, "dxa"))]],
                    [1000, 2000, 3000])),
        (2, "row 1: a cell spanning two columns of 300 pt; row 2: cells of 150 and 50 pt, the "
            "first spanned column's cell the wider",
         rule_table([[cell(para(run("Spanning cell")),
                           width(6000, "dxa") + '<w:gridSpan w:val="2"/>')],
                     [cell(para(run("Hundred fifty")), width(3000, "dxa")),
                      cell(para(run("Fifty")), width(1000, "dxa"))]], [3000, 1000])),
        (3, "three cells, auto, each holding one unbreakable word of another width ("
            + ", ".join(SHARE_WORDS) + "), together wider than the text width",
         rule_table([[cell(para(run(word)), auto) for word in SHARE_WORDS]], EVEN_GRID)),
        (4, "w:tblW 100 % (pct 5000), cells auto, borders of 6 pt",
         rule_table(autofit_cells([auto] * 3), EVEN_GRID, tbl_w=(5000, "pct"),
                    border_eighths=48)),
        (5, "w:tblW 100 % (pct 5000), cells auto, borders of 3 pt",
         rule_table(autofit_cells([auto] * 3), EVEN_GRID, tbl_w=(5000, "pct"),
                    border_eighths=24)),
        # Cases 01 and 02 span up to the last column; here the span ends before it, where
        # the explanations of E-table-autofit-15's case 8 give different grids.
        (6, "row 1: a cell spanning the first two of three columns, of 300 pt, and a cell of "
            "50 pt; row 2: cells of 50, 100 and 50 pt",
         rule_table([[cell(para(run("Spanning two")),
                           width(6000, "dxa") + '<w:gridSpan w:val="2"/>'),
                      cell(para(run("Third")), width(1000, "dxa"))],
                     [cell(para(run("Fifty")), width(1000, "dxa")),
                      cell(para(run("Hundred")), width(2000, "dxa")),
                      cell(para(run("Last")), width(1000, "dxa"))]], [1000, 2000, 1000])),
    ]
    return autofit_doc(
        "E-table-autofit-shares",
        "How Word's autofit shares width in compatibility mode 15: a cell spanning three "
        "columns, a spanning cell over a wider first column, minimum widths of three "
        "different words that together exceed the text width, 100 % tables with borders of 6 "
        "and 3 pt, and a span that ends before the last column",
        cases,
    )


def table_autofit_beside(mode: int, flag: str | None = None) -> Doc:
    said = {None: "", "doNotAutofitConstrainedTables": "-constrained"}[flag]
    setting = f", with w:{flag}" if flag else ""
    picture = vml_picture(
        "image1.png", "f1",
        "position:absolute;margin-left:0;margin-top:0;width:216pt;height:108pt;z-index:1;"
        "mso-position-horizontal-relative:margin;mso-position-vertical-relative:text",
        "square", first=True)
    small = [[cell(para(run(f"Cell {r}{c}")), width(0, "auto")) for c in "abc"] for r in (1, 2)]
    fixed = [[cell(para(run(f"Cell {r}{c}")), width(1000, "dxa")) for c in "abc"]
             for r in (1, 2)]
    cases = [
        (1, "a floating picture of 216 x 108 pt at the left margin, square wrap, then an "
            "autofit table (cells auto) of about 120 pt, which fits beside it",
         para(picture + run("The picture is anchored here.")) + rule_table(small, EVEN_GRID)),
        (2, "the same picture, then a fixed table of three 50 pt columns (150 pt), which fits "
            "beside it",
         para(vml_picture(
             "image1.png", "f2",
             "position:absolute;margin-left:0;margin-top:0;width:216pt;height:108pt;"
             "z-index:2;mso-position-horizontal-relative:margin;"
             "mso-position-vertical-relative:text", "square")
              + run("The picture is anchored here."))
         + rule_table(fixed, [1000] * 3, tbl_w=(3000, "dxa"), fixed=True)),
    ]
    # Each case starts a page, so that case 02's picture cannot meet case 01's.
    body = "".join(para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1) + xml + para()
                   for n, label, xml in cases)
    return Doc(
        f"E-table-autofit-beside{said}-{mode}",
        "Whether a table that fits beside a floating picture of 216 x 108 pt with square wrap "
        "stays beside it: an autofit table of about 120 pt and a fixed one of 150 pt, each on "
        "a page of its own, in "
        f"compatibility mode {mode}{setting}",
        body + para(run("End of the document.")),
        media=(("image1.png", grey_png(96, 48)),),
        mode=mode,
        compat_flags=(flag,) if flag else (),
    )


def table_autofit_grow_15() -> Doc:
    return autofit_doc(
        "E-table-autofit-grow-15",
        "The cases w:growAutofit changed in compatibility mode 14 (E-table-autofit-grow-14: "
        "minimum widths wider than the text, a table beside a floating picture), in "
        "compatibility mode 15 with w:growAutofit",
        autofit_setting_cases(1),
        compat_flags=("growAutofit",),
    )


def header_repeat_limits() -> list[Doc]:
    header = "<w:tblHeader/>"
    body_rows = [row_cells([f"Body {r:02d}a", f"Body {r:02d}b", f"Body {r:02d}c"])
                 for r in range(1, 11)]

    def header_row(r: int, count: int) -> tuple:
        return ([cell(numbered_lines(f"Head {r}", count)), cell(para(run(f"Head {r}b"))),
                 cell(para(run(f"Head {r}c")))], header)

    def table_of(rows: list) -> str:
        return rule_table(rows, EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True,
                          border_eighths=48)

    return [
        page_case("E-table-header-repeat-limit",
                  "Whether Word repeats header rows (w:tblHeader) that together take just "
                  "under a page: two header rows of 22 lines each (about 600 pt), 10 body "
                  "rows, then a paragraph between the table and the end of the document",
                  "rows 1 and 2 are header rows of 22 lines each; 10 body rows follow",
                  table_of([header_row(1, 22), header_row(2, 22)] + body_rows)
                  + para(run("After the table."))),
        page_case("E-table-header-repeat-single-tall",
                  "Whether Word repeats a single header row (w:tblHeader) taller than a page, "
                  "a cell of 60 lines, followed by 10 body rows and the end of the document",
                  "row 1 is a header row of 60 lines; 10 body rows follow",
                  table_of([header_row(1, 60)] + body_rows)),
    ]


def exact_height_valign() -> Doc:
    def table_of(rule: str, tc_pr: str) -> str:
        return rule_table(
            [row_cells(["r1c1", "r1c2", "r1c3"]),
             ([cell(para(run("Short")), tc_pr), cell(para(run("r2c2"))),
               cell(para(run("r2c3")))], f'<w:trHeight w:val="800" w:hRule="{rule}"/>'),
             row_cells(["r3c1", "r3c2", "r3c3"])],
            EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True, border_eighths=12,
        )

    cases = [
        ("row 2 is exactly 40 pt high and holds one line, at the top (w:vAlign top)",
         table_of("exact", '<w:vAlign w:val="top"/>')),
        ("the same, centred (w:vAlign center)", table_of("exact", '<w:vAlign w:val="center"/>')),
        ("the same, at the bottom (w:vAlign bottom)",
         table_of("exact", '<w:vAlign w:val="bottom"/>')),
        ("row 2 is at least 40 pt high (w:hRule atLeast) and holds one line, centred",
         table_of("atLeast", '<w:vAlign w:val="center"/>')),
    ]
    body = "".join(table_case(n, label, xml) for n, (label, xml) in enumerate(cases, 1))
    return Doc(
        "E-table-row-exact-valign",
        "Where Word puts a line in a row of exact height (w:trHeight, w:hRule exact) taller "
        "than it, at each vertical alignment (top, centre, bottom), and in a row of at least "
        "that height for contrast",
        body + para(run("End of the document.")),
    )


def nested_empty_paragraph_14() -> Doc:
    inner = rule_table([[cell(para(run(f"in{r}{c}"))) for c in "ab"] for r in (1, 2)],
                       [1500, 1500], tbl_w=(3000, "dxa"), fixed=True)

    def outer(after: str) -> str:
        return rule_table([[cell(para(run("Outer a")) + inner + after),
                            cell(para(run("Outer b")))]],
                          [4513, 4513], tbl_w=(TEXT_W, "dxa"), fixed=True)

    cases = [
        ("the first cell holds a line, a nested table and an empty paragraph", outer(para())),
        ("the same, with a paragraph of text after the nested table",
         outer(para(run("After the nested table")))),
    ]
    body = "".join(table_case(n, label, xml) for n, (label, xml) in enumerate(cases, 1))
    return Doc(
        "E-table-nested-empty-para-14",
        "Whether the empty paragraph that ends a cell after a nested table takes height in "
        "compatibility mode 14 (in mode 15 it takes none): a nested table followed by an "
        "empty paragraph, and by a paragraph of text for contrast",
        body + para(run("End of the document.")),
        mode=14,
    )


def shaded_lines(count: int, height: float, band: int) -> str:
    """count empty paragraphs of an exact height, shaded in bands of band paragraphs that
    alternate between grey and dark grey, so that a raster shows how many Word drew."""
    return "".join(
        para(space=spacing(line=("exact", height)),
             shading=GREY if (n // band) % 2 == 0 else "808080")
        for n in range(count)
    )


# Letter and A5, in twips.
LETTER = (12240, 15840)
A5 = (8391, 11906)


def header_cut() -> Doc:
    # E-header-no-room and E-header-taller-than-page: Word draws 28 lines of 12 pt of a header
    # taller than the room for it on A4, with the header 35.4 pt from the edge. The cut may
    # fall after 28 lines, or at a height (about 336 pt, or 0.4 of the page), or at a
    # distance from the edge; each section changes one of those.
    header_lines = page_para(lines([f"header line {n}" for n in range(1, 41)]))
    cases = [
        ("a header of 400 empty lines of exact 1 pt, shaded in bands of 20, on A4",
         "headerReference", shaded_lines(400, 1, 20), {}),
        ("a header of 200 empty lines of exact 2 pt, shaded in bands of 10, on A4",
         "headerReference", shaded_lines(200, 2, 10), {}),
        ("a header of 40 lines of 12 pt, 72 pt from the edge, on A4",
         "headerReference", header_lines, {"header_distance": 1440}),
        ("a header of 40 lines of 12 pt on a Letter page", "headerReference", header_lines,
         {"size": LETTER}),
        ("a header of 40 lines of 12 pt on an A5 page", "headerReference", header_lines,
         {"size": A5}),
        ("a footer of 200 empty lines of exact 2 pt, shaded in bands of 10, on A4",
         "footerReference", shaded_lines(200, 2, 10), {}),
    ]
    # A section without a header of its own shows the previous section's, so the footer's
    # case gets an empty header (E-section-restart-parity shows Word doing so).
    parts, sections = [], []
    for n, (label, element, content, options) in enumerate(cases, 1):
        kind = "header" if element == "headerReference" else "footer"
        name = f"{kind}{n}.xml"
        parts.append(header_part(name, content))
        refs = ((element, "default", name),)
        if kind == "footer":
            parts.append(header_part(f"header{n}.xml", page_para()))
            refs = (("headerReference", "default", f"header{n}.xml"),) + refs
        sections.append(([run(f"Case {n:02d}: {label}")], section(refs=refs, **options)))
    return Doc(
        "E-header-cut",
        "Where Word cuts a header or footer taller than the room for it: lines of exact 1 and "
        "2 pt, a header 72 pt from the edge, a Letter and an A5 page, and a footer under an "
        "empty header; each case is a section of its own",
        sectioned(sections),
        headers=tuple(parts),
        last_section=sections[-1][1],
    )


def para_shading_borders_sides() -> Doc:
    # E-para-shading-borders: with a box border the fill reaches the lines; with a left
    # border only it keeps its border-less extent; the space between two shaded paragraphs
    # is shaded.
    text = "shaded text that runs over several lines of one paragraph, " * 5
    apart = page_para(run("not shaded"))
    after_12 = spacing(after=12, line=("exact", 12))
    before_12 = spacing(before=12, line=("exact", 12))
    body = "".join([
        page_para(run("Case 01: left and right borders, 4 pt from the text: ") + run(text),
                  shading=SHADE, borders=paragraph_borders(4, ("left", "right"))) + apart,
        page_para(run("Case 02: top and bottom borders, 4 pt from the text: ") + run(text),
                  shading=SHADE, borders=paragraph_borders(4, ("top", "bottom"))) + apart,
        page_para(run("Case 03: a left border only, 0 pt from the text: ") + run(text),
                  shading=SHADE, borders=paragraph_borders(0, ("left",))) + apart,
        page_para(run("Case 04: a shaded paragraph with 12 pt after: ") + run(text),
                  shading=SHADE, space=after_12),
        page_para(run("Case 04: then an unshaded one with 12 pt before"), space=before_12)
        + apart,
        page_para(run("Case 05: an unshaded paragraph with 12 pt after"), space=after_12),
        page_para(run("Case 05: then a shaded one with 12 pt before: ") + run(text),
                  shading=SHADE, space=before_12),
    ])
    return Doc(
        "E-para-shading-borders-sides",
        "Paragraph shading with left and right borders only, top and bottom borders only, "
        "and a left border 0 pt from the text, and the space between a shaded and an "
        "unshaded paragraph, each way round: how far the fill reaches",
        body,
    )


# Page numbers whose letters repeat 20, 30, 31, 40, 50 and 64 times (520, 780, 781, 1040,
# 1300, 1664), between 53, which Word shows as letters, and 1665, which it does not; and
# Roman numerals past 4999.
LETTER_STARTS = [520, 780, 781, 1040, 1300, 1664, 5000, 10000]


def number_formats_letters() -> Doc:
    sections = []
    for n, start in enumerate(LETTER_STARTS, 1):
        contents = [run(f"Case {n:02d}: page numbers restarted at {start}")]
        contents += [run(f"PAGE \\* {switch}: ") + field(f"PAGE \\* {switch}")
                     for switch in ("Arabic", "ALPHABETIC", "alphabetic", "ROMAN", "roman")]
        sections.append((contents, section(page_start=start)))
    return Doc(
        "E-number-formats-letters",
        "PAGE fields as letters and Roman numerals at page numbers 520, 780, 781, 1040, 1300 "
        "and 1664, whose letters repeat 20 to 64 times, and at 5000 and 10000, past 4999",
        sectioned(sections),
        last_section=sections[-1][1],
    )


# Every half point from 8 to 14 pt.
SCRIPT_STEPS = [8 + k / 2 for k in range(13)]


def superscript_steps() -> Doc:
    # E-superscript-sizes: the rise and the drop fit no simple formula at 8 to 48 pt.
    body, n = "", 0
    for font in ("Calibri", "Liberation Sans"):
        fonts = (f'<w:rFonts w:ascii="{font}" w:hAnsi="{font}" w:eastAsia="{font}" '
                 f'w:cs="{font}"/>')
        for size in SCRIPT_STEPS:
            n += 1
            hp = half_points(size)
            props = fonts + f'<w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/>'
            body += labelled(
                n, f"{font} {size:g} pt, superscript then subscript",
                styled_run("Base", props),
                styled_run("123", props + '<w:vertAlign w:val="superscript"/>'),
                styled_run(" Base", props),
                styled_run("456", props + '<w:vertAlign w:val="subscript"/>'))
    return Doc(
        "E-superscript-steps",
        "The size and the baseline shift of superscript and subscript text at every half "
        "point from 8 to 14 pt, in Calibri and in Liberation Sans",
        body,
    )


def table_float_center_margins() -> Doc:
    # E-table-float-align: a table centred by w:tblpXSpec, horizontal anchor left out, sat at
    # the centre of the page, which equal margins could not tell from the centre between
    # them. Here the left margin is 144 pt and the right one 36 pt; each table is placed
    # vertically from the page, so that none covers another.
    body = ""
    for n, (label, anchor, y) in enumerate([
        ("w:tblpXSpec center, no horizontal anchor", "", 2000),
        ("w:tblpXSpec center, w:horzAnchor margin", ' w:horzAnchor="margin"', 4400),
        ("w:tblpXSpec center, w:horzAnchor page", ' w:horzAnchor="page"', 6800),
        ("w:tblpXSpec center, w:horzAnchor text", ' w:horzAnchor="text"', 9200),
    ], 1):
        spec = f'w:vertAnchor="page"{anchor} w:tblpXSpec="center" w:tblpY="{y}"'
        body += para(run(f"Case {n:02d}: a table with {label}, {y // 20} pt from the top of "
                         "the page"))
        body += floating_table(spec) + para()
    last = section(sides=(2880, 720))
    return Doc(
        "E-table-float-center-margins",
        "Floating tables centred by w:tblpXSpec on a page whose left margin is 144 pt and "
        "right margin 36 pt, with no horizontal anchor and anchored to the margin, the page "
        "and the text: whether Word centres them between the margins or on the page",
        body,
        last_section=last,
    )


def table_style_size_pair(defaults: int, normal: int) -> Doc:
    # E-table-style-defaults-size-14 and E-table-style-size-*-14 left two rules for when
    # Normal's size overrides a table style's in mode 14: its 11 or 12 pt is ignored unless
    # smaller than the defaults, or its size is ignored when it equals the defaults or is
    # 12 pt. Defaults 13 with Normal 12 (the first keeps 12, the second 14) and defaults 10
    # with Normal 11 (the first keeps 14, the second 11) tell them apart.
    big = table_style(
        "Big", [],
        whole='<w:pPr><w:jc w:val="center"/></w:pPr>'
        '<w:rPr><w:sz w:val="28"/><w:szCs w:val="28"/></w:rPr>',
    )
    hp = half_points(normal)
    body = table_case(
        1, f"a table in the style Big (14 pt, centred); document defaults {defaults} pt, "
        f"Normal {normal} pt and left-aligned",
        styled_table("Big", named_cells(2, 2), widths=[TEXT_W // 2] * 2),
    ) + para(run("Case 02: a paragraph after the table, in Normal"))
    return Doc(
        f"E-table-style-defaults-size-{defaults}-{normal}-14",
        f"Whether a Normal style of {normal} pt overrides the 14 pt of a table style when the "
        f"document defaults are {defaults} pt, in compatibility mode 14",
        body,
        styles=big,
        normal_props='<w:pPr><w:jc w:val="left"/></w:pPr>'
        f'<w:rPr><w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/></w:rPr>',
        run_default_size=defaults,
        mode=14,
    )


# Spaces after five underlined words in Calibri 11 pt, and where they end, for a paragraph
# indented 72 pt from the right margin (2.49 pt a space; 75 end 11 pt before the margin).
TRAILING_SPACES_INDENT = [
    (46, "11 pt before the right indent"),
    (65, "36 pt past the right indent, 36 pt before the margin"),
    (84, "11 pt past the right margin"),
    (120, "101 pt past the right margin, 29 pt past the edge of the page"),
]


def underline_trailspace_indent() -> Doc:
    # E-underline-trailspace-margin: with ulTrailSpace, the underline of trailing spaces on a
    # left-aligned line stops at the right margin. Here the paragraph has a right indent of
    # 72 pt: does it stop at the indent or at the margin?
    single = underline_props("single")
    body = ""
    for n, (count, where) in enumerate(TRAILING_SPACES_INDENT, 1):
        body += para(run(f"Case {n:02d}: right indent 72 pt; 5 underlined words, {count} "
                         f"spaces and an underlined word; the spaces end {where}:"))
        body += para(styled_run(" ".join(["underlined"] * 5) + " " * count + "underlined",
                                single), ind={"right": 1440})
    return Doc(
        "E-underline-trailspace-indent",
        "Underlined trailing spaces in paragraphs with a right indent of 72 pt, ending before "
        "the indent, between it and the margin, past the margin and past the edge of the "
        "page, with the w:compat setting ulTrailSpace: whether the underline stops at the "
        "indent or at the margin",
        body,
        compat_flags=("ulTrailSpace",),
    )


# Text boxes and shapes (#465, #468): DrawingML shapes of Word 2010 and later (wps:wsp,
# [MS-ODRAWXML] 2.3.4), in an mc:Choice without the mc:Fallback ECMA-376 Part 3 leaves
# optional, inline (wp:inline) or floating (wp:anchor, ECMA-376 Part 1, §20.4.2.3).
EMU_PER_PT = 12700
# A black outline of 0.5 pt, so that a box's frame shows in the reference.
THIN_LINE = '<a:ln w="6350"><a:solidFill><a:srgbClr val="000000"/></a:solidFill></a:ln>'
NO_LINE = "<a:ln><a:noFill/></a:ln>"
NO_FILL = "<a:noFill/>"


def emu(points: float) -> int:
    value = points * EMU_PER_PT
    if value != int(value):
        raise ValueError(f"{points} pt is not a whole number of EMUs")
    return int(value)


def graphic(uri: str, content: str) -> str:
    return (f'<a:graphic xmlns:a="{A_NS}"><a:graphicData uri="{uri}">{content}'
            "</a:graphicData></a:graphic>")


def wps_shape(
    width: float,
    height: float,
    content: str | None = None,
    *,
    fill: str = NO_FILL,
    line: str = THIN_LINE,
    insets: tuple[float, float, float, float] | None = None,
    anchor: str = "t",
    fit: str = "<a:noAutofit/>",
    style: str = "",
    overflow: str | None = None,
    wrap: str = "square",
) -> str:
    """The graphic of a rectangle of width x height pt: a text box holding content (its
    paragraphs), or with content None a shape without text; insets (left, top, right,
    bottom) in points, or None to write none (ECMA-376 Part 1, §21.1.2.1.1 gives their
    defaults); anchor and fit are bodyPr's vertical anchor and autofit, overflow its
    vertOverflow, None to write none, wrap its wrap, "none" for lines that are not broken at
    the box's width; style a wps:style."""
    kind = '<wps:cNvSpPr txBox="1"/>' if content is not None else "<wps:cNvSpPr/>"
    size = f'<a:ext cx="{emu(width)}" cy="{emu(height)}"/>'
    sp_pr = (f'<wps:spPr><a:xfrm><a:off x="0" y="0"/>{size}</a:xfrm>'
             f'<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>{fill}{line}</wps:spPr>')
    box = (f"<wps:txbx><w:txbxContent>{content}</w:txbxContent></wps:txbx>"
           if content is not None else "")
    margins = ""
    if insets is not None:
        margins = "".join(f' {side}Ins="{emu(value)}"'
                          for side, value in zip(("l", "t", "r", "b"), insets))
    if overflow is not None:
        margins = f' vertOverflow="{overflow}"' + margins
    body = (f'<wps:bodyPr rot="0" vert="horz" wrap="{wrap}"{margins} anchor="{anchor}" '
            f'anchorCtr="0">{fit}</wps:bodyPr>')
    return graphic(WPS_NS, f"<wps:wsp>{kind}{sp_pr}{style}{box}{body}</wps:wsp>")


def drawing_picture(name: str, width: float, height: float, effects: str = "",
                    turn: str = "", crop: str = "") -> str:
    """The graphic of a picture (pic:pic) of width x height pt, showing the media part name,
    with the effects of an a:effectLst after its geometry (such as a shadow); turn is the
    attributes of its a:xfrm (rot, flipH, flipV), crop an a:srcRect of its blip fill."""
    size = f'<a:ext cx="{emu(width)}" cy="{emu(height)}"/>'
    return graphic(
        PIC_NS,
        f'<pic:pic xmlns:pic="{PIC_NS}"><pic:nvPicPr><pic:cNvPr id="0" name="{name}"/>'
        f'<pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{media_id(name)}"/>'
        f"{crop}<a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr>"
        f'<a:xfrm{turn}><a:off x="0" y="0"/>{size}</a:xfrm><a:prstGeom prst="rect"><a:avLst/>'
        f"</a:prstGeom>{effects}</pic:spPr></pic:pic>",
    )


def extent(width: float, height: float,
           effects: tuple[float, float, float, float] = (0, 0, 0, 0)) -> str:
    """The extent of a drawing, and how far its effects (a shadow) reach past it on the left,
    top, right and bottom, in points (wp:effectExtent, ECMA-376 Part 1, §20.4.2.6)."""
    reach = " ".join(f'{side}="{emu(value)}"' for side, value in zip("ltrb", effects))
    return (f'<wp:extent cx="{emu(width)}" cy="{emu(height)}"/>'
            f"<wp:effectExtent {reach}/>")


def doc_pr(n: int, hidden: bool = False) -> str:
    """A drawing's wp:docPr of id n, hidden (hidden="1", §20.4.2.5) or not."""
    flag = ' hidden="1"' if hidden else ""
    return f'<wp:docPr id="{n}" name="Drawing {n}"{flag}/>'


def inline_drawing(n: int, width: float, height: float, graphic_xml: str,
                   hidden: bool = False,
                   effects: tuple[float, float, float, float] = (0, 0, 0, 0)) -> str:
    """An inline drawing (wp:inline) of width x height pt; n is its docPr id, unique in the
    document; the reach of its effects (extent())."""
    return (f'<wp:inline distT="0" distB="0" distL="0" distR="0">{extent(width, height, effects)}'
            f"{doc_pr(n, hidden)}<wp:cNvGraphicFramePr/>{graphic_xml}"
            "</wp:inline>")


def anchored_drawing(
    n: int,
    width: float,
    height: float,
    graphic_xml: str,
    *,
    across: tuple[str, float | str],
    down: tuple[str, float | str],
    wrap: str = "<wp:wrapNone/>",
    dist: tuple[float, float, float, float] = (0, 0, 9, 9),
    behind: bool = False,
    relative_height: int | None = None,
    layout_in_cell: bool = True,
    effects: tuple[float, float, float, float] = (0, 0, 0, 0),
    hidden: bool = False,
    anchor_hidden: bool = False,
) -> str:
    """A floating drawing (wp:anchor) of width x height pt, placed across and down as
    (relativeFrom, offset in points, or a wp:align value such as "center"), dist points from
    the text above, below, left and right of it (distT, distB, distL, distR), in front of the
    text or behind it; its relativeHeight (251658240 + n unless given), layoutInCell, the
    reach of its effects (extent()), whether its docPr is hidden, and whether wp:anchor
    itself is (its hidden attribute, between layoutInCell and allowOverlap in the order of
    CT_Anchor's attributes)."""

    def position(value: float | str) -> str:
        if isinstance(value, str):
            return f"<wp:align>{value}</wp:align>"
        return f"<wp:posOffset>{emu(value)}</wp:posOffset>"

    distances = " ".join(f'dist{side}="{emu(value)}"' for side, value in zip("TBLR", dist))
    height_order = 251658240 + n if relative_height is None else relative_height
    anchor_flag = ' hidden="1"' if anchor_hidden else ""
    return (
        f'<wp:anchor {distances} simplePos="0" '
        f'relativeHeight="{height_order}" behindDoc="{int(behind)}" locked="0" '
        f'layoutInCell="{int(layout_in_cell)}"{anchor_flag} allowOverlap="1">'
        '<wp:simplePos x="0" y="0"/>'
        f'<wp:positionH relativeFrom="{across[0]}">{position(across[1])}</wp:positionH>'
        f'<wp:positionV relativeFrom="{down[0]}">{position(down[1])}</wp:positionV>'
        f"{extent(width, height, effects)}{wrap}{doc_pr(n, hidden)}"
        f"<wp:cNvGraphicFramePr/>{graphic_xml}</wp:anchor>"
    )


def shape_run(drawing: str, props: str = "", fallback: str = "") -> str:
    """A run holding a wps shape's drawing, in mc:Choice as Word writes it; props are the
    children of the run's w:rPr, fallback is the w:pict of its mc:Fallback, if it has one."""
    r_pr = f"<w:rPr>{props}</w:rPr>" if props else ""
    other = f"<mc:Fallback>{fallback}</mc:Fallback>" if fallback else ""
    return (f'<w:r>{r_pr}<mc:AlternateContent><mc:Choice Requires="wps"><w:drawing>'
            f"{drawing}</w:drawing></mc:Choice>{other}</mc:AlternateContent></w:r>")


def picture_run(drawing: str, props: str = "") -> str:
    r_pr = f"<w:rPr>{props}</w:rPr>" if props else ""
    return f"<w:r>{r_pr}<w:drawing>{drawing}</w:drawing></w:r>"


def box_lines(prefix: str, count: int, **props) -> str:
    """count paragraphs of a text box reading <prefix> 1, <prefix> 2, ..."""
    return "".join(para(run(f"{prefix} {k}"), **props) for k in range(1, count + 1))


WRAPPING_BOX_TEXT = ("Box text that starts at the insets and runs on long enough to wrap "
                     "onto a second line inside the box.")


def box_cases(cases: list[tuple[str, str]], before: float = 6, after: float = 12) -> str:
    """Each case's label, kept on the page of the paragraph after it, which holds its
    drawing, with before pt above it and after pt below it."""
    return "".join(
        para(run(f"Case {n:02d}: {label}"), space=spacing(before=12), keep_next=True)
        + para(drawing, space=spacing(before=before, after=after))
        for n, (label, drawing) in enumerate(cases, 1)
    )


def inline_box(n: int, width: float, height: float, content: str | None, **options) -> str:
    return shape_run(inline_drawing(n, width, height, wps_shape(width, height, content,
                                                                **options)))


def textbox_insets() -> Doc:
    content = para(run(WRAPPING_BOX_TEXT))
    cases = [
        ("no insets written (the defaults)", None),
        ("insets of 0 on every side", (0, 0, 0, 0)),
        ("insets of 18 pt on every side", (18, 18, 18, 18)),
        ("a left inset of 36 pt and a top inset of 12 pt, 0 on the right and at the bottom",
         (36, 12, 0, 0)),
    ]
    return Doc(
        "E-textbox-insets",
        "Where Word starts the text of a text box (wps:txbx) across and down: no insets "
        "written, insets of 0, of 18 pt, and of other sizes on each side; inline boxes of "
        "216 x 90 pt with a 0.5 pt outline",
        box_cases([(label, inline_box(n, 216, 90, content, insets=insets))
                   for n, (label, insets) in enumerate(cases, 1)])
        + para(run("End of the document.")),
    )


def textbox_anchor() -> Doc:
    cases = []
    for lines_, height_note in ((1, "one line"), (6, "six lines, taller than the box")):
        for value, name in (("t", "top"), ("ctr", "centre"), ("b", "bottom")):
            n = len(cases) + 1
            cases.append((f"anchor {value} ({name}), {height_note}",
                          inline_box(n, 216, 48, box_lines("Box line", lines_), anchor=value)))
    return Doc(
        "E-textbox-anchor",
        "Where Word puts the text of a text box down the box for each vertical anchor "
        "(bodyPr anchor t, ctr and b), with one line and with text taller than the box; "
        "inline boxes of 216 x 48 pt with a 0.5 pt outline, 48 pt of space around each",
        box_cases(cases, before=48, after=48) + para(run("End of the document.")),
    )


def textbox_spacing() -> Doc:
    first = para(run("First paragraph"), space=spacing(before=12))
    last = para(run("Last paragraph"), space=spacing(after=12))
    plain_first, plain_last = para(run("First paragraph")), para(run("Last paragraph"))
    cases = [
        ("anchor top, no space before or after (to compare)", plain_first + plain_last, "t"),
        ("anchor top, 12 pt before the first paragraph", first + plain_last, "t"),
        ("anchor bottom, no space before or after (to compare)", plain_first + plain_last,
         "b"),
        ("anchor bottom, 12 pt after the last paragraph", plain_first + last, "b"),
        ("anchor centre, no space before or after (to compare)", plain_first + plain_last,
         "ctr"),
        ("anchor centre, 12 pt before the first paragraph", first + plain_last, "ctr"),
        ("anchor centre, 12 pt after the last paragraph", plain_first + last, "ctr"),
    ]
    return Doc(
        "E-textbox-spacing",
        "Whether Word keeps the space before the first paragraph and after the last one of "
        "a text box, at the top, bottom and centre anchors; inline boxes of 216 x 72 pt with "
        "insets of 0 and a 0.5 pt outline",
        box_cases([(label, inline_box(n, 216, 72, content, anchor=anchor,
                                      insets=(0, 0, 0, 0)))
                   for n, (label, content, anchor) in enumerate(cases, 1)])
        + para(run("End of the document.")),
    )


def textbox_autofit() -> Doc:
    four = box_lines("Box line", 4)
    spaced = para(run("Spaced line"), space=spacing(before=12, after=12))
    cases = [
        ("spAutoFit, the box written 20 pt tall for four lines", inline_box(
            1, 216, 20, four, fit="<a:spAutoFit/>")),
        ("spAutoFit, the box written 120 pt tall for one line", inline_box(
            2, 216, 120, para(run("One line")), fit="<a:spAutoFit/>")),
        ("noAutofit, the box written 20 pt tall for four lines (to compare)", inline_box(
            3, 216, 20, four)),
        ("spAutoFit, one line with 12 pt before and after, the box written 20 pt tall",
         inline_box(4, 216, 20, spaced, fit="<a:spAutoFit/>")),
    ]
    return Doc(
        "E-textbox-autofit",
        "Whether Word fits a text box to its text when it lays the page out (bodyPr "
        "spAutoFit): a box written too short and one written too tall, a box without "
        "autofit, and a box whose line has space before and after; inline boxes 216 pt wide "
        "with a 0.5 pt outline",
        box_cases(cases, after=60) + para(run("End of the document.")),
    )


def solid(rgb: str) -> str:
    return f'<a:solidFill><a:srgbClr val="{rgb}"/></a:solidFill>'


def outline(width_pt: float, color: str = '<a:srgbClr val="000000"/>', align: str = "") -> str:
    algn = f' algn="{align}"' if align else ""
    return f'<a:ln w="{emu(width_pt)}"{algn}><a:solidFill>{color}</a:solidFill></a:ln>'


def textbox_fill_outline() -> Doc:
    content = para(run("Text in the automatic colour"))
    cases = [
        ("filled 404040 (dark grey), no outline", {"fill": solid("404040"), "line": NO_LINE}),
        ("filled 7F7F7F (middle grey), no outline", {"fill": solid("7F7F7F"),
                                                     "line": NO_LINE}),
        ("filled 002060 (dark blue), no outline", {"fill": solid("002060"), "line": NO_LINE}),
        ("a 6 pt outline, no alignment written (centred on the frame by ECMA-376)",
         {"line": outline(6)}),
        ("a 6 pt outline aligned inside the frame (algn in)", {"line": outline(6, align="in")}),
        ("a 0.5 pt outline (to compare)", {}),
    ]
    return Doc(
        "E-textbox-fill-outline",
        "Text in the automatic colour on dark fills of a text box, and where Word draws an "
        "outline of 6 pt and the text inside it: no alignment written and aligned inside; "
        "inline boxes of 216 x 48 pt",
        box_cases([(label, inline_box(n, 216, 48, content, **options))
                   for n, (label, options) in enumerate(cases, 1)], after=24)
        + para(run("End of the document.")),
    )


def textbox_lists() -> Doc:
    numbering = (abstract_num(1, "1A2B3C01", [level(0, "decimal", "%1.", left=720,
                                                     hanging=360)])
                 + num(1, 1))

    def item(label: str) -> str:
        return para(run(label), list_item=(1, 0))

    box = inline_box(1, 288, 48, item("Box item, first") + item("Box item, second"))
    header_box = inline_box(2, 288, 24, item("Header box item"))
    body = (
        para(run("Case 01: three items of a list in the body, then a text box with two items "
                 "of the same list, then two more items of it in the body"))
        + item("Body item, first") + item("Body item, second") + item("Body item, third")
        + para(box, space=spacing(before=6, after=6))
        + item("Body item after the box, first") + item("Body item after the box, second")
        + para(run("Case 02: the header holds a text box with one item of the same list"))
        + para(run("End of the document."))
    )
    return Doc(
        "E-textbox-lists",
        "How Word numbers a list whose items are in the body and in a text box, and an item "
        "of the same list in a text box of the header: three body items, two in a box, two "
        "more in the body",
        body,
        numbering=numbering,
        headers=(header_part("header1.xml", para(header_box)),),
        last_section=section(refs=(("headerReference", "default", "header1.xml"),)),
    )


def textbox_footer_page() -> Doc:
    box = shape_run(inline_drawing(1, 144, 24, wps_shape(
        144, 24, para(run("page ") + page_field()))))
    body = (para(run("Case 01: the footer holds a text box with a PAGE field; three pages"))
            + para(run("Page 1.")) + para(page_break_run() + run("Page 2."))
            + para(page_break_run() + run("Page 3.")))
    return Doc(
        "E-textbox-footer-page",
        "The number Word shows on each of three pages for a PAGE field in a text box of the "
        "footer: an inline box of 144 x 24 pt with a 0.5 pt outline",
        body,
        headers=(header_part("footer1.xml", para(box)),),
        last_section=section(refs=(("footerReference", "default", "footer1.xml"),)),
    )


def textbox_inline_floating() -> Doc:
    small = inline_box(1, 72, 18, para(run("Box")), insets=(0, 0, 0, 0))
    tall = inline_box(2, 72, 48, para(run("Tall box")))
    from_margin = shape_run(anchored_drawing(3, 144, 48, wps_shape(
        144, 48, para(run("From the margin"))), across=("margin", 144), down=("margin", 360)))
    from_page = shape_run(anchored_drawing(4, 144, 48, wps_shape(
        144, 48, para(run("From the page"))), across=("page", 300), down=("page", 600)))
    body = (
        para(run("Case 01: an inline box of 72 x 18 pt with insets of 0 in a line: before ")
             + small + run(" after."))
        + para(run("Case 02: an inline box of 72 x 48 pt, taller than the line: before ")
               + tall + run(" after."))
        + para(run("Case 03, on the next page: a floating box of 144 x 48 pt, 144 pt from "
                   "the left margin and 360 pt below the top margin, no wrapping"),
               page_break_before=True)
        + para(from_margin + run("The anchor of case 03."))
        + para(run("Case 04: a floating box of 144 x 48 pt, 300 pt from the page's left "
                   "edge and 600 pt below its top, no wrapping"))
        + para(from_page + run("The anchor of case 04."))
        + para(run("End of the document."))
    )
    return Doc(
        "E-textbox-inline-floating",
        "Where Word puts inline text boxes of 18 and 48 pt in a line of 11 pt text, and "
        "floating ones placed from the margin and from the page, without wrapping; each box "
        "with a 0.5 pt outline",
        body,
    )


def textbox_from_paragraph() -> Doc:
    # #465, from the review of #467: in letter-cfpb-validation-notice a centred box placed
    # from a paragraph with space before is about 2 pt from where centring puts it; these
    # cases tell whether centring or the paragraph's top for positioning is off.
    one_line = para(run("One line"))

    def placed(n: int, anchor: str) -> str:
        return shape_run(anchored_drawing(n, 144, 36, wps_shape(
            144, 36, one_line, anchor=anchor, insets=(7.2, 0, 7.2, 0)),
            across=("margin", 144), down=("paragraph", 0)))

    cases = [
        ("anchor centre, from a paragraph with 4 pt before", "ctr", 4),
        ("anchor top, from a paragraph with 4 pt before (to compare)", "t", 4),
        ("anchor bottom, from a paragraph with 4 pt before (to compare)", "b", 4),
        ("anchor centre, from a paragraph with no space before (to compare)", "ctr", 0),
    ]
    # An empty paragraph without space after it lies between each label and the anchor's
    # paragraph: Word lays out the larger of a paragraph's space after and the next one's
    # space before, so the 4 pt take effect, and the box stays clear of the label whichever
    # top of the paragraph Word places it from.
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), space=spacing(before=12), keep_next=True)
        + para(keep_next=True)
        + para(placed(n, anchor) + run(f"The anchor of case {n:02d}."),
               space=spacing(before=before, after=48))
        for n, (label, anchor, before) in enumerate(cases, 1)
    )
    return Doc(
        "E-textbox-from-paragraph",
        "Where Word puts the one line of a text box of 144 x 36 pt, with top and bottom "
        "insets of 0, anchored at the centre, top and bottom and placed 0 pt below the top "
        "of a paragraph with 4 pt space before, and with none; floating, 144 pt from the "
        "left margin, a 0.5 pt outline",
        body + para(run("End of the document.")),
    )


# The text box shape type (o:spt 202), as Word writes it in the VML copy of a text box.
TEXT_BOX_TYPE = (
    '<v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" '
    'path="m,l,21600r21600,l21600,xe"><v:stroke joinstyle="miter"/>'
    '<v:path gradientshapeok="t" o:connecttype="rect"/></v:shapetype>'
)


def vml_box(shape_id: str, style: str, content: str, inset: str | None = None,
            first: bool = False, fill: str | None = None, wrap: str | None = None,
            stroked: bool = True) -> str:
    """A run holding a VML text box (v:shape of the text box type with v:textbox) of the
    given CSS style and v:textbox inset, with a 0.5 pt outline unless not stroked, filled
    with the colour fill (#RRGGBB) when given, and the w10:wrap type wrap when given."""
    insets = f' inset="{inset}"' if inset is not None else ""
    shape_type = TEXT_BOX_TYPE if first else ""
    fill_attrs = f' fillcolor="{fill}"' if fill is not None else ""
    line = ' strokeweight=".5pt"' if stroked else ' stroked="f"'
    wrap_xml = f'<w10:wrap type="{wrap}"/>' if wrap else ""
    return (f'<w:r><w:pict>{shape_type}<v:shape id="{shape_id}" type="#_x0000_t202" '
            f'style="{style}"{fill_attrs}{line}><v:textbox{insets}><w:txbxContent>'
            f"{content}</w:txbxContent></v:textbox>{wrap_xml}</v:shape></w:pict></w:r>")


def textbox_vml() -> Doc:
    content = para(run(WRAPPING_BOX_TEXT))
    size = "width:216pt;height:90pt"
    # Floating, as older documents write them: 144 pt from the left margin and 12 pt below
    # the top of the paragraph that holds the case's anchor, clear of the label above it
    # whether Word takes that top above the paragraph's space before or below it.
    floating = ("position:absolute;margin-left:144pt;margin-top:12pt;" + size
                + ";z-index:{z};mso-position-horizontal-relative:margin")
    cases = [
        ("floating, no inset written (the defaults of VML)",
         vml_box("t1", floating.format(z=1), content, first=True)),
        ("floating, an inset of 18 pt on every side",
         vml_box("t2", floating.format(z=2), content, "18pt,18pt,18pt,18pt")),
        ("floating, an inset of 0, v-text-anchor middle", vml_box(
            "t3", floating.format(z=3) + ";v-text-anchor:middle", para(run("One line")),
            "0,0,0,0")),
        ("floating, an inset of 0, v-text-anchor bottom", vml_box(
            "t4", floating.format(z=4) + ";v-text-anchor:bottom", para(run("One line")),
            "0,0,0,0")),
    ]
    anchored = [(label, box + run(f"The anchor of case {n:02d}."))
                for n, (label, box) in enumerate(cases, 1)]
    inline = [("inline, no inset written (to compare)", vml_box("t5", size, content))]
    return Doc(
        "E-textbox-vml",
        "Where Word puts the text of VML text boxes (w:pict, v:textbox), as older documents "
        "write them, floating: the default inset, an inset of 18 pt, v-text-anchor middle "
        "and bottom; and an inline one; 216 x 90 pt with a 0.5 pt outline",
        box_cases(anchored + inline, after=108) + para(run("End of the document.")),
    )


def textbox_bar_tab() -> Doc:
    two_lines = "two lines of text in one paragraph with a bar tab at 72 pt, " * 2

    def spaced(**props) -> str:
        return para(run(two_lines), tabs=[("bar", 1440)], space=spacing(before=12, after=12),
                    **props)

    body = box_cases([("in a text box of 288 x 120 pt with insets of 0: 12 pt before and "
                       "after the paragraph",
                       inline_box(1, 288, 120, spaced(), insets=(0, 0, 0, 0)))])
    body += para(run("Case 02: the same paragraph in the body, 288 pt wide (to compare)"),
                 space=spacing(before=12))
    body += spaced(ind={"right": TEXT_W - 5760})
    return Doc(
        "E-textbox-bar-tab",
        "How far the line of a bar tab (w:tab w:val=bar) reaches in a paragraph with space "
        "before and after inside a text box, beside the same paragraph in the body",
        body + para(run("End of the document.")),
    )


SHADE_ACCENT = "4F81BD"


def shape_colors() -> Doc:
    def rgb(transform: str = "") -> str:
        return f'<a:srgbClr val="{SHADE_ACCENT}">{transform}</a:srgbClr>'

    def accent(transform: str = "") -> str:
        return f'<a:schemeClr val="accent1">{transform}</a:schemeClr>'

    shade, tint = '<a:shade val="50000"/>', '<a:tint val="50000"/>'
    themed = (f'<wps:style><a:lnRef idx="0"/><a:fillRef idx="1">{accent(shade)}</a:fillRef>'
              '<a:effectRef idx="0"/><a:fontRef idx="minor"/></wps:style>')
    fills = [
        (f"filled RGB {SHADE_ACCENT} (to compare)", rgb()),
        (f"filled RGB {SHADE_ACCENT} shaded 50 %", rgb(shade)),
        (f"filled accent1 ({SHADE_ACCENT}) (to compare)", accent()),
        ("filled accent1 shaded 50 %", accent(shade)),
        (f"filled RGB {SHADE_ACCENT} tinted 50 %", rgb(tint)),
        ("filled accent1 tinted 50 %", accent(tint)),
    ]
    cases = [(label, {"fill": f"<a:solidFill>{color}</a:solidFill>", "line": NO_LINE})
             for label, color in fills]
    cases += [
        ("no fill of its own; wps:style fills it from the theme's first fill (phClr) with "
         "accent1 shaded 50 %", {"fill": "", "line": NO_LINE, "style": themed}),
        (f"no fill, a 6 pt outline of RGB {SHADE_ACCENT} shaded 50 %",
         {"line": outline(6, rgb(shade))}),
        ("no fill, a 6 pt outline of accent1 shaded 50 %", {"line": outline(6, accent(shade))}),
    ]
    return Doc(
        "E-shape-colors",
        "The colours Word draws for shapes filled or outlined with an RGB colour and with "
        "the scheme's accent1 (both 4F81BD) shaded and tinted 50 %, and filled from the "
        "theme through wps:style; inline shapes of 100 x 40 pt without text",
        box_cases([(label, inline_box(n, 100, 40, None, **options))
                   for n, (label, options) in enumerate(cases, 1)], after=6)
        + para(run("End of the document.")),
        theme=True,
        theme_overrides=(("accent1", SHADE_ACCENT),),
    )


# Character and line units on paragraphs of other sizes and on document grids (#452): each
# case gives a value in units and a different one in points, so that the reference shows
# which one Word took, and in units of which size.
UNIT_TEXT = "text long enough to wrap onto a second line, so that the hanging indent shows " * 2


def size_props(size: float) -> str:
    hp = half_points(size)
    return f'<w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/>'


def paragraph_units_sizes() -> Doc:
    styles = (
        '<w:style w:type="paragraph" w:customStyle="1" w:styleId="Size14">'
        '<w:name w:val="Size14"/><w:basedOn w:val="Normal"/>'
        f"<w:rPr>{size_props(14)}</w:rPr></w:style>"
    )
    indent = {"left": 1440, "leftChars": 300, "hanging": 360, "hangingChars": 100}
    before = spacing(before=6, before_lines=100)
    cases = [
        ("a style of 14 pt, the mark 11 pt, the text 10 pt; leftChars 300 beside left 72 pt, "
         "hangingChars 100 beside hanging 18 pt", "Size14", 11, 10, {"ind": indent}),
        ("no style (Normal, 11 pt), the mark 14 pt, the text 10 pt; the same indents", None,
         14, 10, {"ind": indent}),
        ("no style (Normal, 11 pt), the mark 10 pt, the text 14 pt; the same indents", None,
         10, 14, {"ind": indent}),
        ("a style of 14 pt, mark and text 14 pt as well (to compare); the same indents",
         "Size14", None, None, {"ind": indent}),
        ("a style of 14 pt, the mark 11 pt, the text 10 pt; beforeLines 100 beside 6 pt "
         "before", "Size14", 11, 10, {"space": before}),
        ("no style (Normal, 11 pt), the mark 14 pt, the text 10 pt; beforeLines 100 beside "
         "6 pt before", None, 14, 10, {"space": before}),
    ]
    body = ""
    for n, (label, style_id, mark, size, props) in enumerate(cases, 1):
        toggles = size_props(size) if size is not None else ""
        content = styled_run(f"Case {n:02d}: {label}: ", toggles) + styled_run(UNIT_TEXT,
                                                                                toggles)
        body += para(content, p_style=style_id, shading=GREY,
                     mark=size_props(mark) if mark is not None else None, **props)
        body += para(run("Between the cases."))
    return Doc(
        "E-paragraph-units-sizes",
        "Which size a character unit (w:leftChars, w:hangingChars) and a line unit "
        "(w:beforeLines) take when the paragraph mark, the text and the paragraph style have "
        "different sizes; each beside a different value in points",
        body,
        styles=styles,
    )


def grid_doc(name: str, purpose: str, grid: str, cases: list[tuple[str, dict]]) -> Doc:
    body = ""
    for n, (label, props) in enumerate(cases, 1):
        body += para(run(f"Case {n:02d}: {label}: {UNIT_TEXT}"), shading=GREY, **props)
        body += para(run("Between the cases."))
    return Doc(name, purpose, body, last_section=section(grid=grid))


def paragraph_units_line_grid() -> Doc:
    return grid_doc(
        "E-paragraph-units-line-grid",
        "What a line unit (w:beforeLines, w:afterLines) is on a document grid of lines "
        "(w:docGrid w:type lines, a pitch of 24 pt), each beside a different value in points",
        '<w:docGrid w:type="lines" w:linePitch="480"/>',
        [
            ("beforeLines 100 beside 6 pt before", {"space": spacing(before=6,
                                                                       before_lines=100)}),
            ("beforeLines 50 beside 6 pt before", {"space": spacing(before=6,
                                                                      before_lines=50)}),
            ("6 pt before only (to compare)", {"space": spacing(before=6)}),
            ("afterLines 100 beside 6 pt after", {
                "space": '<w:spacing w:after="120" w:afterLines="100"/>'}),
        ],
    )


def paragraph_units_char_grid() -> Doc:
    indent = {"left": 1440, "leftChars": 200}
    return grid_doc(
        "E-paragraph-units-char-grid",
        "What a character unit (w:leftChars, w:hangingChars) is on a document grid of lines "
        "and characters (w:docGrid w:type linesAndChars, w:charSpace 40960, 10 pt added to "
        "each character's pitch), each beside a different value in points",
        '<w:docGrid w:type="linesAndChars" w:linePitch="360" w:charSpace="40960"/>',
        [
            ("leftChars 200 beside left 72 pt", {"ind": indent}),
            ("hangingChars 100 beside hanging 18 pt, left 72 pt", {
                "ind": {"left": 1440, "hanging": 360, "hangingChars": 100}}),
            ("left 72 pt only (to compare)", {"ind": {"left": 1440}}),
        ],
    )


# Pictures in hidden runs (#447): hidden text is not drawn when Word prints or exports;
# whether its pictures are, inline or floating, DrawingML or VML.
VANISH = "<w:vanish/>"


def hidden_pictures() -> Doc:
    def picture(n: int, props: str = "") -> str:
        return picture_run(inline_drawing(n, 72, 36, drawing_picture("image1.png", 72, 36)),
                           props)

    def floating(n: int, props: str = "") -> str:
        return picture_run(anchored_drawing(
            n, 72, 72, drawing_picture("image2.png", 72, 72), across=("margin", 300),
            down=("paragraph", 0)), props)

    vml_floating = ("position:absolute;margin-left:300pt;margin-top:0;width:72pt;"
                    "height:72pt;z-index:1;mso-position-horizontal-relative:margin")
    hidden = styled_run("hidden text ", VANISH)
    cases = [
        ("a visible inline picture (to compare)", run("Before ") + picture(1) + run(" after.")),
        ("an inline picture in a hidden run, after hidden text",
         run("Before ") + hidden + picture(2, VANISH) + run(" after.")),
        ("an inline VML picture in a hidden run, after hidden text",
         run("Before ") + hidden + vml_picture("image1.png", "p1", "width:72pt;height:36pt",
                                               first=True, props=VANISH) + run(" after.")),
        ("a floating picture whose anchor run is hidden, 300 pt from the left margin",
         floating(3, VANISH) + run("Visible text of the anchor's paragraph.")),
        ("a floating VML picture in a hidden run, 300 pt from the left margin",
         vml_picture("image2.png", "p2", vml_floating, "none", props=VANISH)
         + run("Visible text of the anchor's paragraph.")),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), space=spacing(before=12))
        + para(content, space=spacing(after=60))
        for n, (label, content) in enumerate(cases, 1)
    )
    body += para(run("Case 06: a paragraph hidden whole, its mark too, holding an inline "
                     "picture; the next line follows it"), space=spacing(before=12))
    body += para(styled_run("Hidden paragraph ", VANISH) + picture(4, VANISH), mark=VANISH)
    body += para(run("The line after the hidden paragraph."))
    return Doc(
        "E-hidden-pictures",
        "Whether Word draws pictures in hidden runs (w:vanish): inline and floating, "
        "DrawingML and VML, and in a paragraph hidden whole, beside a visible picture; each "
        "picture a grey PNG of its own size",
        body + para(run("End of the document.")),
        media=(("image1.png", grey_png(96, 48)), ("image2.png", grey_png(96, 96))),
    )


def exact_height_cut() -> Doc:
    # #461: where Word cuts text taller than a row of exact height when the cell has margins
    # or the text reaches past the cell, and whether it draws a nested table's picture whole.
    def exact_table(height_twips: int, content: str, tc_pr: str = "") -> str:
        return rule_table(
            [row_cells(["r1c1", "r1c2", "r1c3"]),
             ([cell(content, tc_pr), cell(para(run("r2c2"))), cell(para(run("r2c3")))],
              f'<w:trHeight w:val="{height_twips}" w:hRule="exact"/>'),
             row_cells(["r3c1", "r3c2", "r3c3"])],
            EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True, border_eighths=12,
        )

    margins = ('<w:tcMar><w:top w:w="200" w:type="dxa"/><w:bottom w:w="200" w:type="dxa"/>'
               "</w:tcMar>")
    wide = para(run("Text indented past both edges of the cell, long enough to wrap " * 2),
                ind={"left": -400, "right": -400})
    inner = rule_table(
        [[cell(para(vml_picture("image1.png", "p1", "width:30pt;height:90pt", first=True)))]],
        [1800], tbl_w=(1800, "dxa"), fixed=True, border_eighths=4,
    )
    cases = [
        ("row 2 is exactly 40 pt high; its first cell has top and bottom margins of 10 pt "
         "and holds 6 lines", exact_table(800, numbered_lines("Cut", 6), margins)),
        ("row 2 is exactly 30 pt high; its first cell holds a paragraph indented -20 pt on "
         "both sides, of several lines", exact_table(600, wide)),
        ("row 2 is exactly 40 pt high; its first cell holds a nested table whose cell holds "
         "an inline picture 90 pt tall", exact_table(800, inner + para())),
    ]
    body = "".join(table_case(n, label, xml) for n, (label, xml) in enumerate(cases, 1))
    return Doc(
        "E-table-row-exact-cut",
        "Where Word cuts text taller than a row of exact height (w:hRule exact) whose cell "
        "has top and bottom margins, whose text is indented past the cell's edges, and whose "
        "nested table holds a picture taller than the row",
        body + para(run("End of the document.")),
        media=(("image1.png", grey_png(40, 120)),),
    )


# Page-break marks Word writes in a row that crosses a page (#472): the rows of these cases
# have cells of 20 lines of exact 12 pt that start low on a page of their own, and the shape
# a case is about at the start of a later cell of the crossing row and of the next row.
def exact_lines(prefix: str, count: int) -> str:
    return "".join(page_para(run(f"{prefix} {k:02d}")) for k in range(1, count + 1))


def crossing_case(n: int, label: str, table_xml: str, filler_lines: int = 40) -> str:
    """Case n on pages of its own: its label, filler lines, then its table, which crosses
    into the next page."""
    return (page_para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1)
            + exact_lines("Filler", filler_lines) + table_xml
            + page_para(run(f"After case {n:02d}.")))


def crossing_table(shapes: tuple[str, str] = ("", ""), *, paragraphs: bool = False,
                   rows: list | None = None, header: tuple | None = None) -> str:
    """Three columns: row 1 crosses the page in every cell, its second cell starting with
    the first of shapes, and row 2 starts with the second; with paragraphs, the shapes are
    whole paragraphs put first in those cells. rows replaces both rows, and header is a
    row put before them."""
    def start(shape: str, label: str) -> str:
        if paragraphs:
            return shape + page_para(run(label))
        return page_para(shape + run(label))

    crossing = [cell(exact_lines("First cell", 20)),
                cell(start(shapes[0], "Second cell") + exact_lines("Second cell", 19)),
                cell(exact_lines("Third cell", 20))]
    next_row = [cell(start(shapes[1], "Next row")), cell(page_para(run("Next row b"))),
                cell(page_para(run("Next row c")))]
    body = [header] if header else []
    body += rows if rows is not None else [crossing, next_row]
    return rule_table(body, EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True, border_eighths=4)


def nested_if_field() -> str:
    """An IF field whose code holds another field, as { IF { = 2 + 2 } = 4 "..." "..." }."""
    def char(kind: str) -> str:
        return f'<w:r><w:fldChar w:fldCharType="{kind}"/></w:r>'

    def code(value: str) -> str:
        return f'<w:r><w:instrText xml:space="preserve"> {escape(value)} </w:instrText></w:r>'

    return (char("begin") + code("IF") + char("begin") + code("= 2 + 2") + char("separate")
            + run("4") + char("end") + code('= 4 "Nested result " "Other result "')
            + char("separate") + run("Nested result ") + char("end"))


FORM_FIELDS = {
    "FORMCHECKBOX": '<w:checkBox><w:sizeAuto/><w:default w:val="0"/></w:checkBox>',
    "FORMDROPDOWN": ('<w:ddList><w:listEntry w:val="First choice"/>'
                     '<w:listEntry w:val="Second choice"/></w:ddList>'),
    "FORMTEXT": "<w:textInput/>",
}


def form_field(kind: str, name: str) -> str:
    """A legacy form field as Word writes it: its w:ffData in the begin mark; only FORMTEXT
    has a result."""
    data = (f'<w:ffData><w:name w:val="{name}"/><w:enabled/><w:calcOnExit w:val="0"/>'
            f"{FORM_FIELDS[kind]}</w:ffData>")
    result = run("Typed text ") if kind == "FORMTEXT" else ""
    return (f'<w:r><w:fldChar w:fldCharType="begin">{data}</w:fldChar></w:r>'
            f'<w:r><w:instrText xml:space="preserve"> {kind} </w:instrText></w:r>'
            f'<w:r><w:fldChar w:fldCharType="separate"/></w:r>{result}'
            '<w:r><w:fldChar w:fldCharType="end"/></w:r>')


def row_break_fields() -> Doc:
    def forms(kind: str, name: str) -> tuple[str, str]:
        return form_field(kind, f"{name}1"), form_field(kind, f"{name}2")

    cases = [
        ("an IF field whose code holds another field starts the second cell and the next row",
         (nested_if_field(), nested_if_field())),
        ("a check box (FORMCHECKBOX) starts the second cell and the next row",
         forms("FORMCHECKBOX", "Check")),
        ("a drop-down list (FORMDROPDOWN) starts the second cell and the next row",
         forms("FORMDROPDOWN", "Choice")),
        ("a text form field (FORMTEXT), which has a result, starts the second cell and the "
         "next row (to compare)", forms("FORMTEXT", "Text")),
    ]
    body = "".join(crossing_case(n, label, crossing_table(shapes))
                   for n, (label, shapes) in enumerate(cases, 1))
    return Doc(
        "E-row-break-fields",
        "The page-break marks Word writes in a table row that crosses a page when a field "
        "whose code holds another field, or a legacy form field, starts a later cell of the "
        "row and the next row",
        body + page_para(run("End of the document.")),
    )


def row_break_hidden() -> Doc:
    styles = (style("character", "HiddenChar", VANISH)
              + style("paragraph", "HiddenPara", VANISH, based_on="Normal"))
    hidden_by_style = '<w:r><w:rPr><w:rStyle w:val="HiddenChar"/></w:rPr>' + text(
        "Hidden by a style ") + "</w:r>"
    hidden_paragraph = page_para(run("A paragraph hidden by its style"), p_style="HiddenPara")
    hidden_directly = styled_run("Hidden directly ", VANISH)
    cases = [
        ("text hidden through a character style starts the second cell and the next row",
         crossing_table((hidden_by_style, hidden_by_style))),
        ("a paragraph hidden through its paragraph style, its mark too, comes first in the "
         "second cell and the next row",
         crossing_table((hidden_paragraph, hidden_paragraph), paragraphs=True)),
        ("text hidden by the run's own w:vanish starts the second cell and the next row "
         "(to compare)", crossing_table((hidden_directly, hidden_directly))),
    ]
    body = "".join(crossing_case(n, label, table_xml)
                   for n, (label, table_xml) in enumerate(cases, 1))
    return Doc(
        "E-row-break-hidden",
        "The page-break marks Word writes in a table row that crosses a page when text "
        "hidden through a character or paragraph style starts a later cell of the row and "
        "the next row",
        body + page_para(run("End of the document.")),
        styles=styles,
    )


REVISION = 'w:author="Officewright" w:date="2026-01-01T00:00:00Z"'


def row_break_revisions() -> Doc:
    def deleted(k: int) -> str:
        return (f'<w:del w:id="{k}" {REVISION}><w:r><w:delText xml:space="preserve">'
                "Deleted words </w:delText></w:r></w:del>")

    def inserted(k: int) -> str:
        return f'<w:ins w:id="{k}" {REVISION}>{run("Inserted words ")}</w:ins>'

    def moved(k: int, kind: str, name: str) -> str:
        # A move's source and destination share the name of their ranges; k and k + 1 are
        # the ids of the range and of the moved run.
        return (f'<w:{kind}RangeStart w:id="{k}" {REVISION} w:name="{name}"/>'
                f'<w:{kind} w:id="{k + 1}" {REVISION}>{run("Moved words ")}</w:{kind}>'
                f'<w:{kind}RangeEnd w:id="{k}"/>')

    # Every revision and range has an id of its own.
    cases = [
        ("deleted text (w:del) starts the second cell and the next row",
         crossing_table((deleted(1), deleted(2))), ""),
        ("text moved away (w:moveFrom) starts the second cell and the next row; it moved to "
         "the end of this label: ",
         crossing_table((moved(10, "moveFrom", "move1"), moved(12, "moveFrom", "move2"))),
         moved(14, "moveTo", "move1") + moved(16, "moveTo", "move2")),
        ("inserted text (w:ins) starts the second cell and the next row (to compare)",
         crossing_table((inserted(3), inserted(4))), ""),
    ]
    body = ""
    for n, (label, table_xml, after_label) in enumerate(cases, 1):
        body += (page_para(run(f"Case {n:02d}: {label}") + after_label,
                           page_break_before=n > 1)
                 + exact_lines("Filler", 40) + table_xml
                 + page_para(run(f"After case {n:02d}.")))
    # A paragraph of lines that crosses a page, with deleted, moved-away and hidden text in
    # its lines before the crossing: what the text before and after Word's mark counts.
    values = [f"Paragraph line {k:02d}" for k in range(1, 31)]
    crossing = (lines(values[:10]) + "<w:r><w:br/></w:r>" + deleted(5)
                + moved(20, "moveFrom", "move3") + styled_run("Hidden words ", VANISH)
                + lines(values[10:]))
    n = len(cases) + 1
    body += (page_para(run(f"Case {n:02d}: a paragraph of 30 lines crosses the page; deleted, "
                           "moved-away and hidden words are in its 11th line; they moved to "
                           "the end of this label: ") + moved(22, "moveTo", "move3"),
                       page_break_before=True)
             + exact_lines("Filler", 40) + page_para(crossing))
    return Doc(
        "E-row-break-revisions",
        "The page-break marks Word writes in a table row that crosses a page when deleted, "
        "moved-away or inserted text starts a later cell of the row and the next row, and in "
        "a paragraph that crosses a page after deleted, moved-away and hidden words",
        body + page_para(run("End of the document.")),
    )


def row_break_numbers() -> Doc:
    # The shapes of #454's Risks: a next row whose first line is only its number, below a
    # page number alone on top of the page (an even header) and below a repeated header row
    # with a "#" column; and two cells of a row that cross the same page.
    def numbered_row(number: str) -> list:
        return [cell(page_para(run(number))), cell(page_para(run("Widget"))),
                cell(page_para(run("Next row c")))]

    crossing = [cell(exact_lines("First cell", 20)), cell(exact_lines("Second cell", 20)),
                cell(exact_lines("Third cell", 20))]
    two_cells = [cell(exact_lines("First cell", 20)), cell(page_para(run("Short cell"))),
                 cell(exact_lines("Third cell", 20))]
    header = ([cell(page_para(run("#"))), cell(page_para(run("Item"))),
               cell(page_para(run("Note")))], "<w:tblHeader/>")
    cases = [
        ("the next row's first cell holds only its number, 2, and pages of even numbers have "
         "a header of the page number alone", crossing_table(rows=[crossing,
                                                                   numbered_row("2")])),
        ("a header row with a # column repeats on every page; the next row's first cell holds "
         "only its number, 4", crossing_table(rows=[crossing, numbered_row("4")],
                                              header=header)),
        ("the first and third cells of the row cross the page, the second does not; the next "
         "row starts on the next page", crossing_table(rows=[two_cells, numbered_row("6")])),
    ]
    body = "".join(crossing_case(n, label, table_xml)
                   for n, (label, table_xml) in enumerate(cases, 1))
    headers = (header_part("header1.xml", page_para(run("Teaming Agreement"))),
               header_part("header2.xml", page_para(page_field())))
    return Doc(
        "E-row-break-numbers",
        "The page-break marks Word writes when the row after one that crosses a page starts "
        "with a cell of its number alone, below a header of the page number alone or a "
        "repeated header row with a # column, and when two cells of the row cross the page",
        body + page_para(run("End of the document.")),
        headers=headers,
        even_and_odd_headers=True,
        last_section=section(refs=(("headerReference", "default", "header1.xml"),
                                   ("headerReference", "even", "header2.xml"))),
    )


# Whether Word reads a font's DMAP table before cmap (#458): the DMAP font of
# tests/fonts-word/test-dmap maps A to the glyph of B, B to that of A and U+E000, which its
# cmap lacks, to that of Z; its cmap is Noto Sans's.
DMAP_FONT = "Officewright Test DMAP"
DMAP_SAMPLE = "AB\ue000Z"


def dmap_font() -> Doc:
    cases = [
        ("A, B, U+E000 and Z in Officewright Test DMAP, 24 pt, in all four slots",
         run(DMAP_SAMPLE, font=DMAP_FONT, size=24)),
        ("the same characters in Noto Sans, 24 pt (to compare)",
         run(DMAP_SAMPLE, font="Noto Sans", size=24)),
        ("A and B alone in Officewright Test DMAP, 24 pt, in all four slots",
         run("AB", font=DMAP_FONT, size=24)),
    ]
    body = "".join(para(run(f"Case {n:02d}: {label}"), space=spacing(before=12))
                   + para(sample) for n, (label, sample) in enumerate(cases, 1))
    return Doc(
        "E-dmap-font",
        "Whether Word reads a font's DMAP table (ISO/IEC 14496-22:2026) before cmap: A, B, "
        "U+E000 and Z in Officewright Test DMAP, whose DMAP swaps A and B and gives U+E000 "
        "the glyph of Z, beside the same text in Noto Sans",
        body + para(run("End of the document.")),
    )


# Footnotes and endnotes (ECMA-376 §17.11), written as Word writes a document's notes: a
# footnotes and an endnotes part, each with its separator (id -1) and continuation separator
# (id 0), which the document-wide w:footnotePr and w:endnotePr of settings.xml name. Word
# takes the placement of footnotes from the sections and ignores the document's (MS-OI29500
# 2.1.309 a); the rule documents show what it does with the rest.
NOTE_KINDS = ("footnote", "endnote")


def has_notes(doc: Doc) -> bool:
    return bool(doc.footnotes or doc.endnotes)


def note_props(pos: str | None = None, fmt: str | None = None, start: int | None = None,
               restart: str | None = None) -> str:
    """The note properties of footnotes and endnotes (ECMA-376 Part 1 §17.11.11 and
    §17.11.5) in their order: the placement (w:pos), the number format, the first number and
    where the numbers restart."""
    values = (("pos", pos), ("numFmt", fmt), ("numStart", start), ("numRestart", restart))
    return "".join(f'<w:{name} w:val="{value}"/>' for name, value in values if value is not None)


def section_notes(footnotes: str = "", endnotes: str = "") -> str:
    """A section's w:footnotePr and w:endnotePr, of note_props() each, for section()."""
    return ((f"<w:footnotePr>{footnotes}</w:footnotePr>" if footnotes else "")
            + (f"<w:endnotePr>{endnotes}</w:endnotePr>" if endnotes else ""))


def note_settings(doc: Doc) -> str:
    """settings.xml's w:footnotePr and w:endnotePr: the document's properties, then the
    separators and the continuation notice the notes parts hold."""
    if not has_notes(doc):
        if (doc.footnote_props or doc.endnote_props or doc.continuation_notice
                or doc.endnote_continuation_notice):
            raise ValueError(f"{doc.name}: note properties without notes")
        return ""
    notice = (f'<w:footnote w:id="{len(doc.footnotes) + 1}"/>'
              if doc.continuation_notice else "")
    end_notice = (f'<w:endnote w:id="{len(doc.endnotes) + 1}"/>'
                  if doc.endnote_continuation_notice else "")
    return (f'<w:footnotePr>{doc.footnote_props}<w:footnote w:id="-1"/><w:footnote w:id="0"/>'
            f"{notice}</w:footnotePr>"
            f'<w:endnotePr>{doc.endnote_props}<w:endnote w:id="-1"/><w:endnote w:id="0"/>'
            f"{end_notice}</w:endnotePr>")


def notes_xml(doc: Doc, kind: str) -> str:
    """The footnotes or endnotes part: the separator, the continuation separator, the notes
    and the continuation notice, if it has one."""
    single = '<w:pPr><w:spacing w:after="0" w:line="240" w:lineRule="auto"/></w:pPr>'
    entries = [
        f'<w:{kind} w:type="separator" w:id="-1"><w:p>{single}<w:r><w:separator/></w:r>'
        f"</w:p></w:{kind}>",
        f'<w:{kind} w:type="continuationSeparator" w:id="0"><w:p>{single}'
        f"<w:r><w:continuationSeparator/></w:r></w:p></w:{kind}>",
    ]
    notes = doc.footnotes if kind == "footnote" else doc.endnotes
    entries += [f'<w:{kind} w:id="{n}">{content}</w:{kind}>' for n, content in enumerate(notes, 1)]
    notice = doc.continuation_notice if kind == "footnote" else doc.endnote_continuation_notice
    if notice:
        entries.append(f'<w:{kind} w:type="continuationNotice" w:id="{len(notes) + 1}">'
                       f"{notice}</w:{kind}>")
    content = "".join(entries)
    return f"<w:{kind}s {namespaces(content)}>{content}</w:{kind}s>"


def reference_style(kind: str) -> str:
    return f'<w:rPr><w:rStyle w:val="{kind.capitalize()}Reference"/></w:rPr>'


def note_reference(note_id: int, kind: str = "footnote", custom: str | None = None,
                   hidden: bool = False) -> str:
    """The reference mark of a note in the text, in the reference style: its number, or the
    custom mark that follows it (w:customMarkFollows); hidden makes it hidden text."""
    style = reference_style(kind)
    if hidden:
        style = style.replace("</w:rPr>", f"{VANISH}</w:rPr>")
    if custom is None:
        return f'<w:r>{style}<w:{kind}Reference w:id="{note_id}"/></w:r>'
    return (f'<w:r>{style}<w:{kind}Reference w:customMarkFollows="1" w:id="{note_id}"/></w:r>'
            f"<w:r>{style}{text(custom)}</w:r>")


def note(*paragraphs: str, kind: str = "footnote", custom: str | None = None, **props) -> str:
    """A note's paragraphs (their runs) in the note text style, the first starting with the
    note's mark: its number (w:footnoteRef, w:endnoteRef) or the custom mark."""
    style = reference_style(kind)
    mark = f"<w:r>{style}{text(custom)}</w:r>" if custom else f"<w:r>{style}<w:{kind}Ref/></w:r>"
    first, *rest = paragraphs
    return "".join(para(content, p_style=f"{kind.capitalize()}Text", **props)
                   for content in [mark + first, *rest])


def spacer(points: float) -> str:
    """An empty paragraph exactly points tall: room taken on the page without text."""
    return para("", space=spacing(line=("exact", points)))


def numbered_with_refs(prefix: str, count: int, refs: dict[int, str], first: int = 1) -> str:
    """One-line paragraphs <prefix> 01, <prefix> 02 ... up to count, from first; line k
    ends with the words "holds a reference" and refs[k], so that the reference mark is not
    read as part of the line's number."""
    return "".join(
        page_para(run(f"{prefix} {k:02d}" + (" holds a reference" if k in refs else ""))
                  + refs.get(k, ""))
        for k in range(first, count + 1))


def note_pages(sections: list[tuple[list[list[str]], str]]) -> str:
    """Sections of one-line paragraphs, given as (pages, w:sectPr) with each page the
    paragraphs' contents; a later page of a section starts with w:pageBreakBefore. Each
    section's properties are in its last paragraph, but the last section's, which are the
    document's (Doc.last_section)."""
    body = ""
    for n, (pages, properties) in enumerate(sections):
        contents = [(content, k > 0 and i == 0)
                    for k, page in enumerate(pages) for i, content in enumerate(page)]
        for i, (content, new_page) in enumerate(contents):
            last = i == len(contents) - 1 and n < len(sections) - 1
            body += page_para(content, page_break_before=new_page,
                              sect=properties if last else None)
    return body


def footnote_separator() -> Doc:
    body = (page_para(run("Case 01: one footnote of one line under three lines of text"))
            + page_para(run("Body line 2 holds the reference.") + note_reference(1))
            + page_para(run("Body line 3, the last line of the text."))
            + page_para(run("Case 02: a page of 12 pt lines with a reference in Line 10"),
                        page_break_before=True)
            + numbered_with_refs("Line", 70, {10: note_reference(2)}))
    return Doc(
        "E-footnote-separator",
        "The default footnote separator: where Word draws it above a footnote at the foot of "
        "a page of short text, how long and thick it is, where the note's first line starts "
        "below it, and how many 12 pt lines a separator and a note of one line take from a "
        "full page",
        body + page_para(run("End of the document.")),
        footnotes=(note(run(" Footnote 1, one line.")), note(run(" Footnote 2, one line."))),
    )


NOTE_SPACING = spacing(before=6, after=6)


def footnote_two_notes() -> Doc:
    cases = [
        ("two notes from lines 1 and 3; the first note has three lines",
         {1: note_reference(1), 3: note_reference(2)}),
        ("two notes from the same line", {1: note_reference(3) + note_reference(4)}),
        ("two notes whose paragraphs have 6 pt before and after",
         {1: note_reference(5), 2: note_reference(6)}),
        ("one note of two paragraphs", {1: note_reference(7)}),
    ]
    body = "".join(page_para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1)
                   + numbered_with_refs(f"Case {n:02d} line", 3, refs)
                   for n, (label, refs) in enumerate(cases, 1))
    return Doc(
        "E-footnote-two-notes",
        "Two footnotes on a page: the space between them when the first has three lines, two "
        "references in one line, notes whose paragraphs have space before and after, and a "
        "note of two paragraphs",
        body + page_para(run("End of the document.")),
        footnotes=(
            note(lines([" Footnote 1, line 1", "Footnote 1, line 2", "Footnote 1, line 3"])),
            note(run(" Footnote 2, one line.")),
            note(run(" Footnote 3, one line.")),
            note(run(" Footnote 4, one line.")),
            note(run(" Footnote 5, 6 pt before and after."), space=NOTE_SPACING),
            note(run(" Footnote 6, 6 pt before and after."), space=NOTE_SPACING),
            note(run(" Footnote 7, paragraph 1."), run("Footnote 7, paragraph 2.")),
        ),
    )


# The body of an A4 page with 1 inch margins is 697.9 pt tall.
BODY_HEIGHT = (PAGE_H - 2 * MARGIN) / 20


# The cases of E-footnote-no-room: (lines of the note, widow control of the note, room left
# below the reference line in points). Below the reference line, 32 pt hold the separator (a
# line of the 11 pt default text, about 13.4 pt) and one line of the 10 pt note text (about
# 12.2 pt) but not two, 45 pt the separator and two lines but not three, and 10 pt neither.
# Widow control keeps the first and the last two lines of a paragraph together, so it rules
# out every cut of a three-line note, while a four-line one may be cut in the middle.
NO_ROOM_CASES = [(3, False, 32), (3, True, 32), (4, True, 45), (3, False, 10), (1, True, 32)]


def note_lines(prefix: str, count: int) -> str:
    """count lines <prefix>, line 1 ... of a note, in one paragraph; the space that follows
    the note's mark starts the first line only."""
    values = [f"{prefix}, line {k}" for k in range(1, count + 1)]
    return lines([" " + values[0], *values[1:]])


def footnote_no_room(mode: int = 15) -> Doc:
    # The reference is in the last line that fits: the line after it is 48 pt tall.
    body, footnotes = "", []
    for n, (count, widow, left) in enumerate(NO_ROOM_CASES, 1):
        label = f"a {count}-line note, widow control {'on' if widow else 'off'}, {left} pt left"
        body += (page_para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1)
                 + spacer(BODY_HEIGHT - 12 - 12 - left)
                 + page_para(run(f"Case {n:02d}: the line that holds the reference")
                             + note_reference(n))
                 + para(run(f"Case {n:02d}: after the reference line, a line 48 pt tall"),
                        space=spacing(line=("exact", 48))))
        footnotes.append(note(note_lines(f"Footnote {n}", count),
                              widow_control=None if widow else False))
    suffix = "" if mode == 15 else f"-{mode}"
    setting = "" if mode == 15 else f", in compatibility mode {mode}"
    return Doc(
        f"E-footnote-no-room{suffix}",
        "A footnote reference in the last line that fits on a page, with room below it for "
        "the separator and one line of a three-line note, without and with widow control, "
        "for two lines of a four-line note with widow control, for neither, and for a note "
        f"of one line: whether the line moves to the next page or the note is cut{setting}",
        body + page_para(run("End of the document.")),
        footnotes=tuple(footnotes),
        mode=mode,
    )


# The note of E-footnote-long: 40 lines from Line 30, where 337.9 pt are left below the
# reference line, room for the separator and 26 of its lines: it cannot fit on that page.
LONG_NOTE_LINES = 40
LONG_NOTE_REFERENCE = 30


def long_note(name: str, notice: bool) -> Doc:
    label = f"Line 01: a {LONG_NOTE_LINES}-line footnote from Line {LONG_NOTE_REFERENCE}"
    label += ", with a continuation notice" if notice else " that cannot fit on this page"
    body = page_para(run(label)) + numbered_with_refs(
        "Line", 60, {LONG_NOTE_REFERENCE: note_reference(1)}, 2)
    footnote = note(note_lines("Footnote 1", LONG_NOTE_LINES))
    purpose = (f"A footnote of {LONG_NOTE_LINES} lines from Line {LONG_NOTE_REFERENCE}, too tall "
               "for the room below its reference: what Word leaves on the page of its "
               "reference, and the continuation separator above the rest")
    if notice:
        purpose += ", with a continuation notice under the part that is cut"
    return Doc(
        name,
        purpose,
        body + page_para(run("End of the document.")),
        footnotes=(footnote,),
        continuation_notice=(para(run("Continuation notice: the footnote goes on overleaf."),
                                  p_style="FootnoteText") if notice else ""),
    )


def note_section_pages(label: str, refs: str, last: str) -> list[str]:
    """One page of a section: its label, a line ending with refs and a last line."""
    return [run(label), run("Body line 2 holds the reference.") + refs, run(last)]


def footnote_beneath() -> Doc:
    sections = [
        ("Section 1: w:pos beneathText in the section", note_props(pos="beneathText")),
        ("Section 2: w:pos sectEnd in the section", note_props(pos="sectEnd")),
        ("Section 3: w:pos pageBottom in the section", note_props(pos="pageBottom")),
        ("Section 4: no w:footnotePr in the section", ""),
    ]
    pages = [([note_section_pages(label, note_reference(n), "Body line 3, the last line.")],
              section(notes=section_notes(props)))
             for n, (label, props) in enumerate(sections, 1)]
    return Doc(
        "E-footnote-beneath",
        "Footnotes on pages whose text ends high, placed by each section's w:footnotePr: "
        "beneath the text, at the end of the section (sectEnd), at the foot of the page, "
        "and with no placement in the section",
        note_pages(pages),
        footnotes=tuple(note(run(f" Footnote {n}, one line.")) for n in range(1, 5)),
        last_section=pages[-1][1],
    )


def footnote_beneath_settings() -> Doc:
    # One section, whose properties (sect_pr()) have no w:footnotePr.
    body = "".join(page_para(content) for content in note_section_pages(
        "Case 01: w:pos beneathText in the settings only", note_reference(1),
        "Body line 3, the last line."))
    return Doc(
        "E-footnote-beneath-settings",
        "Whether the document-wide w:footnotePr of the settings alone (w:pos beneathText, "
        "none in the section) places a footnote beneath the text on a page whose text ends "
        "high, which MS-OI29500 2.1.309 a says Word takes from the section only",
        body,
        footnotes=(note(run(" Footnote 1, one line.")),),
        footnote_props=note_props(pos="beneathText"),
    )


def ref_lines(prefix: str, first: int, count: int) -> list[str]:
    """count lines, each ending with the reference of the next footnote from id first."""
    return [run(f"{prefix}, line {k + 1} holds a reference") + note_reference(first + k)
            for k in range(count)]


def footnote_numbering() -> Doc:
    sections = [
        # (label, w:footnotePr, references on each page)
        ("Section 1: upperRoman from 5, numbered on",
         note_props(fmt="upperRoman", start=5), [2, 1]),
        ("Section 2: decimal, restart in each section",
         note_props(fmt="decimal", restart="eachSect"), [2]),
        ("Section 3: numbered on, no number format",
         note_props(restart="continuous"), [1]),
        ("Section 4: chicago, restart on each page",
         note_props(fmt="chicago", restart="eachPage"), [5, 2]),
    ]
    pages, first = [], 1
    for label, props, counts in sections:
        section_pages = []
        for k, count in enumerate(counts, 1):
            section_pages.append([run(f"{label}, page {k}")]
                                 + ref_lines(f"Page {k}", first, count))
            first += count
        pages.append((section_pages, section(notes=section_notes(props))))
    # Section 5: a custom mark between two numbered notes.
    custom = [run("Section 5: decimal, restart in each section; a custom mark between notes"),
              run("Line 1 holds a reference") + note_reference(first),
              run("Line 2 holds the custom mark") + note_reference(first + 1, custom="\u2020"),
              run("Line 3 holds a reference") + note_reference(first + 2)]
    pages.append(([custom], section(notes=section_notes(
        note_props(fmt="decimal", restart="eachSect")))))
    footnotes = [note(run(f" Footnote {n}, one line.")) for n in range(1, first)]
    footnotes += [note(run(" Footnote before the custom mark.")),
                  note(run(" Footnote with the custom mark."), custom="\u2020"),
                  note(run(" Footnote after the custom mark."))]
    return Doc(
        "E-footnote-numbering",
        "Footnote numbers set by each section's w:footnotePr: upper Roman from 5 over two "
        "pages, decimal restarting in each section, a section numbered on without a format, "
        "Chicago marks restarting on each page, and a custom mark (w:customMarkFollows) "
        "between two numbered notes",
        note_pages(pages),
        footnotes=tuple(footnotes),
        last_section=pages[-1][1],
    )


def footnote_numbering_settings() -> Doc:
    pages = [
        ([[run("Section 1: no w:footnotePr in the section, page 1")] + ref_lines("Page 1", 1, 2),
          [run("Section 1, page 2")] + ref_lines("Page 2", 3, 1)], section()),
        ([[run("Section 2: upperLetter in the section, page 1")] + ref_lines("Page 1", 4, 1),
          [run("Section 2, page 2")] + ref_lines("Page 2", 5, 1)],
         section(notes=section_notes(note_props(fmt="upperLetter")))),
    ]
    return Doc(
        "E-footnote-numbering-settings",
        "Footnote numbers set by the document-wide w:footnotePr of the settings (lower-case "
        "letters from 3, restarting on each page): in a section without w:footnotePr, and in "
        "one whose w:footnotePr gives upper-case letters only",
        note_pages(pages),
        footnotes=tuple(note(run(f" Footnote {n}, one line.")) for n in range(1, 6)),
        footnote_props=note_props(fmt="lowerLetter", start=3, restart="eachPage"),
        last_section=pages[-1][1],
    )


HALF_GRID = [TEXT_W // 2] * 2


def note_table(first_cell: str, second_cell: str) -> str:
    return rule_table([[cell(first_cell), cell(second_cell)]], HALF_GRID,
                      tbl_w=(TEXT_W, "dxa"), fixed=True)


def footnote_table() -> Doc:
    # Cases 02 and 03 as crossing_case(): the row starts after 41 lines of 12 pt. Line 03 of
    # its first cell fits on page 1 with its note (the separator and one line), which leaves
    # less room there for the row; without a note on page 1, the page holds 17 of the row's
    # lines, so line 18 is on page 2.
    simple = note_table(page_para(run("First cell")),
                        page_para(run("Second cell holds the reference.") + note_reference(1)))
    cases = [(2, 3), (3, 18)]
    body = page_para(run("Case 01: a reference in a cell of a table of one row")) + simple
    body += page_para(run("After case 01."))
    for n, line in cases:
        crossing = note_table(numbered_with_refs("First cell", 20, {line: note_reference(n)}),
                              page_para(run("Second cell")))
        body += crossing_case(n, f"a reference in line {line:02d} of a row cut across pages",
                              crossing)
    return Doc(
        "E-footnote-table",
        "Footnote references in table cells: in a table of one row; in line 3 of a row cut "
        "across two pages, whose note takes room on the first; and in line 18 of such a row, "
        "past the 17 lines the first page holds",
        body + page_para(run("End of the document.")),
        footnotes=tuple(note(run(f" Footnote {n}, one line.")) for n in range(1, 4)),
    )


def endnote_doc_end() -> Doc:
    pages = [
        ([[run("Section 1: one endnote"),
           run("Body line 2 holds a reference") + note_reference(1, "endnote"),
           run("Body line 3, the last line of section 1.")]], section()),
        ([[run("Section 2: two endnotes on a short last page"),
           run("Body line 2 holds two references") + note_reference(2, "endnote")
           + note_reference(3, "endnote"),
           run("Body line 3, the last line of the document.")]], section()),
    ]
    return Doc(
        "E-endnote-doc-end",
        "Endnotes at the end of the document (no placement given) after a short last page: "
        "their separator, their number format by default, and an endnote of two lines",
        note_pages(pages),
        endnotes=(note(run(" Endnote 1, one line."), kind="endnote"),
                  note(run(" Endnote 2, one line."), kind="endnote"),
                  note(lines([" Endnote 3, line 1", "Endnote 3, line 2"]), kind="endnote")),
        last_section=section(),
    )


def endnote_doc_end_full() -> Doc:
    refs = {1: note_reference(1, "endnote"), LINES_PER_PAGE - 1: note_reference(2, "endnote")}
    body = page_para(run("Case 01: 58 lines of 12 pt fill page 1; endnotes from lines 01 and 57"))
    body += numbered_with_refs("Line", LINES_PER_PAGE - 1, refs)
    return Doc(
        "E-endnote-doc-end-full",
        "Endnotes at the end of a document whose last page is full: where they start",
        body,
        endnotes=(note(run(" Endnote 1, one line."), kind="endnote"),
                  note(run(" Endnote 2, one line."), kind="endnote")),
    )


def endnote_section_end(name: str, in_settings: bool) -> Doc:
    where = "the settings" if in_settings else "each section"
    props = section_notes(endnotes=note_props(pos="sectEnd")) if not in_settings else ""
    pages = [
        ([[run(f"Section 1: w:pos sectEnd for endnotes in {where}"),
           run("Body line 2 holds a reference") + note_reference(1, "endnote"),
           run("Body line 3 holds a reference") + note_reference(2, "endnote"),
           run("Body line 4, the last line of section 1.")]], section(notes=props)),
        ([[run("Section 2: a continuous section"),
           run("Body line 2 holds a reference") + note_reference(3, "endnote"),
           run("Body line 3, the last line of section 2.")]],
         section(kind="continuous", notes=props)),
        ([[run("Section 3: a section on the next page"),
           run("Body line 2 holds a reference") + note_reference(4, "endnote"),
           run("Body line 3, the last line of the document.")]], section(notes=props)),
    ]
    return Doc(
        name,
        f"Whether w:pos sectEnd for endnotes in {where} alone puts the endnotes at the end "
        "of each section: after a section followed by a continuous section and after one "
        "followed by a section on the next page",
        note_pages(pages),
        endnotes=tuple(note(run(f" Endnote {n}, one line."), kind="endnote")
                       for n in range(1, 5)),
        endnote_props=note_props(pos="sectEnd") if in_settings else "",
        last_section=pages[-1][1],
    )


def footnote_header() -> Doc:
    # Word's interface puts no footnote into a header or footer; MS-OI29500 2.1.305 a names
    # only comments and text boxes as stories whose references Word ignores. The header and
    # footer repeat on page 2, so their references stand on two pages.
    refs = (("headerReference", "default", "header1.xml"),
            ("footerReference", "default", "footer1.xml"))
    pages = [[run("Case 01: references in the header (note 1), the footer (note 2) and the body"),
              run("Body line 2 holds a reference") + note_reference(3),
              run("Body line 3, the last line of page 1.")],
             [run("Page 2: the header and the footer again"),
              run("Body line 2 holds a reference") + note_reference(4)]]
    return Doc(
        "E-footnote-header",
        "Footnote references in the header and in the footer, on two pages, beside references "
        "in the body: whether Word draws their marks, lays their notes out and numbers them",
        note_pages([(pages, section(refs=refs))]) + page_para(run("End of the document.")),
        headers=(header_part("header1.xml", page_para(
                     run("Header line holds a reference") + note_reference(1))),
                 header_part("footer1.xml", page_para(
                     run("Footer line holds a reference") + note_reference(2)))),
        footnotes=tuple(note(run(f" Footnote {n}, one line.")) for n in range(1, 5)),
        last_section=section(refs=refs),
    )


def footnote_hidden() -> Doc:
    body = (page_para(run("Case 01: three references, the second of them hidden text (w:vanish)"))
            + page_para(run("Line 1 holds a reference") + note_reference(1))
            + page_para(run("Line 2 holds a hidden reference") + note_reference(2, hidden=True))
            + page_para(run("Line 3 holds a reference") + note_reference(3)))
    return Doc(
        "E-footnote-hidden",
        "A footnote whose reference is hidden text, between two visible ones: whether Word "
        "lays its note out and whether it takes a number",
        body + page_para(run("End of the document.")),
        footnotes=tuple(note(run(f" Footnote {n}, one line.")) for n in range(1, 4)),
    )


def footnote_start_continuous() -> Doc:
    pages = [
        ([[run("Section 1: no footnotes"), run("Body line 2, the last line of section 1.")]],
         section()),
        ([[run("Section 2: a continuous section, w:numStart 5, numbered on"),
           run("Line 1 holds a reference") + note_reference(1),
           run("Line 2 holds a reference") + note_reference(2)]],
         section(kind="continuous", notes=section_notes(note_props(start=5)))),
        ([[run("Section 3: on the next page, w:numStart 9, numbered on"),
           run("Line 1 holds a reference") + note_reference(3)]],
         section(notes=section_notes(note_props(start=9)))),
    ]
    return Doc(
        "E-footnote-start-continuous",
        "The first footnote number of a continuous section with w:numStart 5 after a section "
        "without footnotes, and of a section on the next page with w:numStart 9 after it, "
        "both numbered on",
        note_pages(pages),
        footnotes=tuple(note(run(f" Footnote {n}, one line.")) for n in range(1, 4)),
        last_section=pages[-1][1],
    )


# Text wrapped around floating objects (#511; #314, #400): how far Word keeps the text from a
# floating picture or text box, on which sides, and along which outline, for each wrapping
# of DrawingML (wp:wrapSquare, wp:wrapThrough, wp:wrapTight, wp:wrapTopAndBottom, ECMA-376
# Part 1, §20.4.2.17 to §20.4.2.20) and of VML (w10:wrap of the Word extensions of VML,
# ECMA-376 Part 4). Each case's label is kept with the paragraph after it, which holds the
# object at its start and text long enough to run beside it and on below it, past its
# distance below; two cases to a page.
WRAP_SENTENCES = 24


def wrap_text(case: int, sentences: int = WRAP_SENTENCES) -> str:
    """Sentences numbered within the case, so that each line of the reference names
    itself."""
    return " ".join(f"Text {k:02d} of case {case:02d} wraps around the object."
                    for k in range(1, sentences + 1))


def wrap_cases(cases: list[tuple[str, str]], per_page: int = 2,
               sentences: int = WRAP_SENTENCES) -> str:
    """Each case's label, then a paragraph that starts with the case's object and goes on
    with wrap_text; a new page every per_page cases."""
    return "".join(
        para(run(f"Case {n:02d}: {label}"), space=spacing(before=12), keep_next=True,
             page_break_before=n > 1 and (n - 1) % per_page == 0)
        + para(anchor + run(wrap_text(n, sentences)), space=spacing(after=12))
        for n, (label, anchor) in enumerate(cases, 1)
    )


def wrap_square(side: str = "bothSides") -> str:
    return f'<wp:wrapSquare wrapText="{side}"/>'


TOP_AND_BOTTOM = "<wp:wrapTopAndBottom/>"
# Wrapping polygons in the fixed space of 21600 x 21600 Office reads them in, from the
# object's top left corner (MS-OI29500 2.1.1354: ECMA-376 says EMUs), each closed on its
# start.
WHOLE = ((0, 0), (0, 21600), (21600, 21600), (21600, 0), (0, 0))
POINTING_RIGHT = ((0, 0), (0, 21600), (21600, 10800), (0, 0))
DIAMOND = ((10800, 0), (0, 10800), (10800, 21600), (21600, 10800), (10800, 0))
MIDDLE_HALF = ((5400, 5400), (5400, 16200), (16200, 16200), (16200, 5400), (5400, 5400))
# A U open at the top: arms an eighth of the picture wide on its left and right, joined by
# a bar an eighth of it tall at its bottom. Text wrapped through may run into the opening
# between the arms, wrapped tight it may not.
OPEN_TOP = ((0, 0), (0, 21600), (21600, 21600), (21600, 0), (18900, 0), (18900, 18900),
            (2700, 18900), (2700, 0), (0, 0))


def wrap_tight(points: tuple[tuple[int, int], ...], edited: bool,
               side: str = "bothSides", element: str = "wrapTight") -> str:
    """A wp:wrapTight, or with element "wrapThrough" a wp:wrapThrough, of the polygon."""
    (x0, y0), *rest = points
    return (f'<wp:{element} wrapText="{side}"><wp:wrapPolygon edited="{int(edited)}">'
            f'<wp:start x="{x0}" y="{y0}"/>'
            + "".join(f'<wp:lineTo x="{x}" y="{y}"/>' for x, y in rest)
            + f"</wp:wrapPolygon></wp:{element}>")


# The pictures of the DrawingML wrap documents: 108 x 108 pt, a grey PNG of 144 x 144 px.
WRAP_PICTURE = ("image1.png", grey_png(144, 144))


def wrapped_picture(n: int, across: tuple[str, float | str], wrap: str,
                    down: tuple[str, float | str] = ("paragraph", 0),
                    size: tuple[float, float] = (108, 108), **options) -> str:
    return picture_run(anchored_drawing(n, *size, drawing_picture("image1.png", *size),
                                        across=across, down=down, wrap=wrap, **options))


def wrap_square_doc() -> Doc:
    cases = [
        ("square on both sides, at the left margin (distL and distR 9 pt, distT and distB 0)",
         wrapped_picture(1, ("margin", 0), wrap_square())),
        ("square on both sides, at the right margin (wp:align right)",
         wrapped_picture(2, ("margin", "right"), wrap_square())),
        ("square on both sides, centred between the margins (wp:align center)",
         wrapped_picture(3, ("margin", "center"), wrap_square())),
        ("square, wrapText largest, 120 pt from the left margin: more room on the right",
         wrapped_picture(4, ("margin", 120), wrap_square("largest"))),
        ("square, wrapText left, 200 pt from the left margin",
         wrapped_picture(5, ("margin", 200), wrap_square("left"))),
        ("square, wrapText right, 200 pt from the left margin",
         wrapped_picture(6, ("margin", 200), wrap_square("right"))),
        ("square on both sides, at the left margin, every distance 0",
         wrapped_picture(7, ("margin", 0), wrap_square(), dist=(0, 0, 0, 0))),
        ("square on both sides, at the left margin, every distance 18 pt",
         wrapped_picture(8, ("margin", 0), wrap_square(), dist=(18, 18, 18, 18))),
        ("square on both sides, at the left margin, 36 pt below the paragraph's top",
         wrapped_picture(9, ("margin", 0), wrap_square(), down=("paragraph", 36))),
    ]
    # Case 10: the anchor paragraph holds one line; the paragraphs after it wrap too.
    taller = (para(run("Case 10: square on both sides, at the left margin, anchored in a "
                       "paragraph of one line: the two paragraphs after it wrap around it"),
                   space=spacing(before=12), keep_next=True, page_break_before=True)
              + para(wrapped_picture(10, ("margin", 0), wrap_square())
                     + run("The anchor of case 10, one line."), space=spacing(after=12))
              + para(run(wrap_text(10, 4)), space=spacing(after=12))
              + para(run(" ".join(f"Text {k:02d} of case 10 wraps around the object."
                                  for k in range(5, WRAP_SENTENCES + 1)))))
    return Doc(
        "E-wrap-square",
        "Where Word puts text wrapped square (wp:wrapSquare) around a floating DrawingML "
        "picture of 108 x 108 pt: at the left and right margins and centred, on both sides, "
        "on the largest side, on the left or right only, with distances of 0 and 18 pt, 36 pt "
        "below the anchor paragraph's top, and around the paragraphs after a one-line anchor "
        "paragraph",
        wrap_cases(cases) + taller + para(run("End of the document.")),
        media=(WRAP_PICTURE,),
    )


def wrap_tight_doc() -> Doc:
    cases = [
        ("tight on both sides, at the left margin, a polygon of the whole picture not edited "
         "(edited 0, as Word writes it for a picture)",
         wrapped_picture(1, ("margin", 0), wrap_tight(WHOLE, False))),
        ("square on both sides, at the left margin (to compare)",
         wrapped_picture(2, ("margin", 0), wrap_square())),
        ("tight on both sides, at the left margin, an edited polygon: a triangle pointing "
         "right, from the left edge to the middle of the right edge",
         wrapped_picture(3, ("margin", 0), wrap_tight(POINTING_RIGHT, True))),
        ("tight on both sides, centred between the margins, an edited diamond polygon",
         wrapped_picture(4, ("margin", "center"), wrap_tight(DIAMOND, True))),
        ("tight on both sides, at the left margin, an edited polygon of the middle half of "
         "the picture, which the text may overlap",
         wrapped_picture(5, ("margin", 0), wrap_tight(MIDDLE_HALF, True))),
        ("tight on both sides, at the left margin, the whole picture with distT and distB "
         "of 18 pt, which tight wrapping may ignore",
         wrapped_picture(6, ("margin", 0), wrap_tight(WHOLE, False), dist=(18, 18, 9, 9))),
        ("tight on both sides, centred between the margins, an edited polygon shaped as a U "
         "open at the top (to compare with case 08)",
         wrapped_picture(7, ("margin", "center"), wrap_tight(OPEN_TOP, True))),
        ("through (wp:wrapThrough) on both sides, centred between the margins, the same U "
         "open at the top: text may run into its opening",
         wrapped_picture(8, ("margin", "center"), wrap_tight(OPEN_TOP, True,
                                                            element="wrapThrough"))),
    ]
    return Doc(
        "E-wrap-tight",
        "Where Word puts text wrapped tight (wp:wrapTight) and through (wp:wrapThrough) "
        "around a floating DrawingML picture of 108 x 108 pt, by its wrapping polygon (in the "
        "space of 21600 x 21600 of MS-OI29500 2.1.1354): the whole picture, a triangle, a "
        "diamond, the middle half and a U open at the top, with square wrapping to compare, "
        "and distances above and below",
        wrap_cases(cases) + para(run("End of the document.")),
        media=(WRAP_PICTURE,),
    )


def wrap_top_bottom_doc() -> Doc:
    # The anchor run of case 05 comes after the paragraph's first three sentences.
    later = (run(" ".join(f"Text {k:02d} of case 05 wraps around the object."
                          for k in range(1, 4)) + " ")
             + wrapped_picture(5, ("margin", 0), TOP_AND_BOTTOM, size=(144, 72)))
    cases = [
        ("top and bottom, at the left margin, a picture of 144 x 72 pt (distT and distB 0)",
         wrapped_picture(1, ("margin", 0), TOP_AND_BOTTOM, size=(144, 72))),
        ("top and bottom, at the left margin, distT and distB 12 pt",
         wrapped_picture(2, ("margin", 0), TOP_AND_BOTTOM, size=(144, 72),
                         dist=(12, 12, 9, 9))),
        ("top and bottom, centred, a picture of 72 x 72 pt: no text beside it",
         wrapped_picture(3, ("margin", "center"), TOP_AND_BOTTOM, size=(72, 72))),
        ("top and bottom, at the left margin, 40 pt below the paragraph's top",
         wrapped_picture(4, ("margin", 0), TOP_AND_BOTTOM, down=("paragraph", 40),
                         size=(144, 72))),
        ("top and bottom, the anchor run after the paragraph's first three sentences, "
         "placed at the paragraph's top", ""),
        ("top and bottom, on a page of its own, 150 pt below the page's top edge",
         wrapped_picture(6, ("margin", 0), TOP_AND_BOTTOM, down=("page", 150),
                         size=(144, 72))),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), space=spacing(before=12), keep_next=True,
             page_break_before=n in (3, 5, 6))
        + para((later + run(" ".join(f"Text {k:02d} of case 05 wraps around the object."
                                    for k in range(4, WRAP_SENTENCES + 1))))
               if n == 5 else anchor + run(wrap_text(n, 40 if n == 6 else WRAP_SENTENCES)),
               space=spacing(after=12))
        for n, (label, anchor) in enumerate(cases, 1)
    )
    return Doc(
        "E-wrap-top-bottom",
        "Where Word puts text wrapped top and bottom (wp:wrapTopAndBottom) around a floating "
        "DrawingML picture: at the left margin, with distances of 12 pt, a narrow picture "
        "centred, 40 pt below the paragraph's top, an anchor run in the middle of its "
        "paragraph, and a picture placed from the page's top",
        body + para(run("End of the document.")),
        media=(WRAP_PICTURE,),
    )


# The text boxes of the wrap documents: 180 x 90 pt, filled light grey (BFBFBF), with two
# short paragraphs.
BOX_FILL = "BFBFBF"


def box_paragraphs(case: int) -> str:
    return para(run(f"Box of case {case:02d}")) + para(run("Second line of the box"))


def wrapped_box(n: int, across: tuple[str, float | str], wrap: str, fill: str = BOX_FILL,
                line: str = THIN_LINE, **options) -> str:
    return shape_run(anchored_drawing(
        n, 180, 90, wps_shape(180, 90, box_paragraphs(n), fill=solid(fill), line=line),
        across=across, down=("paragraph", 0), wrap=wrap, **options))


def wrap_textbox_doc() -> Doc:
    cases = [
        ("square on both sides, at the left margin",
         wrapped_box(1, ("margin", 0), wrap_square())),
        ("square on both sides, centred between the margins",
         wrapped_box(2, ("margin", "center"), wrap_square())),
        ("tight on both sides, at the left margin, a polygon of the whole box not edited",
         wrapped_box(3, ("margin", 0), wrap_tight(WHOLE, False))),
        ("top and bottom, at the left margin",
         wrapped_box(4, ("margin", 0), TOP_AND_BOTTOM)),
        ("no wrapping, in front of the text, at the left margin: the box covers it",
         wrapped_box(5, ("margin", 0), "<wp:wrapNone/>")),
        ("no wrapping, behind the text (behindDoc), at the left margin",
         wrapped_box(6, ("margin", 0), "<wp:wrapNone/>", behind=True)),
        ("square on both sides, at the left margin, filled white without an outline, as "
         "forms draw instruction boxes",
         wrapped_box(7, ("margin", 0), wrap_square(), fill="FFFFFF", line=NO_LINE)),
    ]
    return Doc(
        "E-wrap-textbox",
        "Where Word puts text around a floating DrawingML text box (wps:wsp) of 180 x 90 pt "
        "filled light grey: wrapped square at the margin and centred, tight, top and bottom, "
        "and not wrapped in front of and behind the text, and a white box without an outline",
        wrap_cases(cases) + para(run("End of the document.")),
    )


def wrap_vml_doc() -> Doc:
    def floating(x: str, extra: str = "") -> str:
        return ("position:absolute;" + x + ";margin-top:0;width:108pt;height:108pt;z-index:1;"
                "mso-position-horizontal-relative:margin;mso-position-vertical-relative:"
                "text" + extra)

    left = floating("margin-left:0")
    cases = [
        ("square, at the left margin (no wrap distances written)",
         vml_picture("image1.png", "w1", left, "square", first=True)),
        ("square, centred between the margins (mso-position-horizontal center)",
         vml_picture("image1.png", "w2", floating("margin-left:0", ";mso-position-horizontal:"
                                                  "center"), "square")),
        ("tight, at the left margin, no wrapcoords written",
         vml_picture("image1.png", "w3", left, "tight")),
        ("tight, at the left margin, wrapcoords 0 0, 0 21600, 21600 10800, 0 0 (a triangle "
         "pointing right)",
         vml_picture("image1.png", "w4", left, "tight",
                     shape_attrs=' wrapcoords="0 0 0 21600 21600 10800 0 0"')),
        ("top and bottom, at the left margin",
         vml_picture("image1.png", "w5", left, "topAndBottom")),
        ("square, 200 pt from the left margin, side left: text on the left only",
         vml_picture("image1.png", "w6", floating("margin-left:200pt"), "square",
                     wrap_attrs=' side="left"')),
        ("square, at the left margin, wrap distances of 18 pt on every side "
         "(mso-wrap-distance-left and the others)",
         vml_picture("image1.png", "w7", left + ";mso-wrap-distance-left:18pt;"
                     "mso-wrap-distance-top:18pt;mso-wrap-distance-right:18pt;"
                     "mso-wrap-distance-bottom:18pt", "square")),
        ("through, centred between the margins, wrapcoords of a U open at the top "
         "(0 0, 0 21600, 21600 21600, 21600 0, 18900 0, 18900 18900, 2700 18900, 2700 0, 0 0)",
         vml_picture("image1.png", "w8", floating("margin-left:0", ";mso-position-horizontal:"
                                                  "center"), "through",
                     shape_attrs=' wrapcoords="' + " ".join(f"{x} {y}" for x, y in OPEN_TOP)
                     + '"')),
        ("positioned absolutely at the left margin, no w10:wrap written",
         vml_picture("image1.png", "w9", left)),
    ]
    return Doc(
        "E-wrap-vml",
        "Where Word puts text wrapped around a floating VML picture (w:pict, w10:wrap) of "
        "108 x 108 pt: square at the margin and centred, tight without and with wrapcoords, "
        "top and bottom, on the left side only, with wrap distances of 18 pt, through with "
        "wrapcoords of a U, and with no w10:wrap",
        wrap_cases(cases) + para(run("End of the document.")),
        media=(WRAP_PICTURE,),
    )


def wrap_vml_textbox_doc() -> Doc:
    def floating(extra: str = "") -> str:
        return ("position:absolute;margin-left:0;margin-top:0;width:180pt;height:90pt;"
                "z-index:1;mso-position-horizontal-relative:margin;"
                "mso-position-vertical-relative:text" + extra)

    fill = f"#{BOX_FILL}"
    cases = [
        ("square, at the left margin",
         vml_box("b1", floating(), box_paragraphs(1), first=True, fill=fill, wrap="square")),
        ("tight, at the left margin",
         vml_box("b2", floating(), box_paragraphs(2), fill=fill, wrap="tight")),
        ("top and bottom, at the left margin",
         vml_box("b3", floating(), box_paragraphs(3), fill=fill, wrap="topAndBottom")),
        ("no wrapping, in front of the text: the box covers it",
         vml_box("b4", floating(), box_paragraphs(4), fill=fill, wrap="none")),
        ("no wrapping, behind the text (a negative z-index)",
         vml_box("b5", floating().replace("z-index:1", "z-index:-251658240"),
                 box_paragraphs(5), fill=fill, wrap="none")),
        ("square, at the left margin, filled white without an outline",
         vml_box("b6", floating(), box_paragraphs(6), fill="#FFFFFF", wrap="square",
                 stroked=False)),
    ]
    return Doc(
        "E-wrap-vml-textbox",
        "Where Word puts text around a floating VML text box (v:textbox, w10:wrap) of "
        "180 x 90 pt filled light grey: wrapped square, tight, top and bottom, not wrapped "
        "in front of and behind the text, and a white box without an outline",
        wrap_cases(cases) + para(run("End of the document.")),
    )


# Batch 12. The height of a paragraph mark and of the run of a line break larger than the
# text, in table cells (#537, for #359): out of cells Word gives a line the height of its
# text alone (E-smallcaps-15), while the letterhead rows of generated/invoice-en-standard
# and letter-uk are taller than their text. Every run, mark and break is Liberation Sans,
# the document defaults too, so that only the sizes differ.
CELL_FONT = "Liberation Sans"


def sized(size: float) -> str:
    """The w:rPr content of Liberation Sans at size pt, for a paragraph mark."""
    hp = half_points(size)
    return f'<w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/>'


def nine(value: str) -> str:
    return run(value, size=9)


def mark_cells(case: int) -> list[str]:
    """Case 01's cells: 9 pt text with the default 11 pt mark, and with a 20 pt mark."""
    return [para(nine(f"Case {case:02d} cell 1: 9 pt text, 11 pt mark")),
            para(nine(f"Case {case:02d} cell 2: 9 pt text, 20 pt mark"), mark=sized(20))]


def break_cells(case: int) -> list[str]:
    """Case 02's cells: three lines of 9 pt text broken by w:br in runs of 9, 11 and 20 pt,
    the mark 9 pt."""
    cells = []
    for n, size in enumerate((9, 11, 20), 1):
        line = f"Case {case:02d} cell {n}"
        brk = f"<w:r>{rpr(size=size)}<w:br/></w:r>"
        cells.append(para(
            nine(f"{line} line 1") + brk + nine(f"{line} line 2, {size} pt break")
            + brk + nine(f"{line} line 3"), mark=sized(9)))
    return cells


def cell_mark_height(mode: int) -> Doc:
    thirds = [TEXT_W // 3] * 3
    halves = [TEXT_W // 2] * 2

    def after(case: int) -> str:
        return para(run(f"The paragraph after the table of case {case:02d}."))

    two_paragraphs = [
        para(nine("Case 03 cell 1: first paragraph, 9 pt mark"), mark=sized(9))
        + para(nine("Case 03 cell 1: last paragraph, 20 pt mark"), mark=sized(20)),
        para(nine("Case 03 cell 2: first paragraph, 9 pt mark"), mark=sized(9))
        + para(nine("Case 03 cell 2: last paragraph, 9 pt mark"), mark=sized(9)),
    ]
    body = (
        para(run("Case 01: one row of two cells; 9 pt text, its paragraph mark 11 pt (the "
                 "document default) and 20 pt"))
        + table(mark_cells(1), halves) + after(1)
        + para(run("Case 02: one row of three cells; 9 pt text broken by w:br into three "
                   "lines, the breaks' runs 9, 11 and 20 pt, the marks 9 pt"))
        + table(break_cells(2), thirds) + after(2)
        + para(run("Case 03: one row of two cells, each of two paragraphs of 9 pt text: the "
                   "last mark 20 pt in the first cell, 9 pt in the second"))
        + table(two_paragraphs, halves) + after(3)
        + para(run("Case 04: the paragraphs of cases 01 and 02 in the body, not in a table"))
        + "".join(mark_cells(4)) + "".join(break_cells(4))
        + para(run("Case 05: the header holds the tables of cases 01 and 02, as letterheads "
                   "do; the body starts below the header"))
        + para(run("End of the document."))
    )
    header = (table(mark_cells(5), halves)
              + para(nine("Between the header's tables"), mark=sized(9))
              + table(break_cells(5), thirds)
              + para(nine("After the header's tables"), mark=sized(9)))
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-cell-mark-height{suffix}",
        "How tall Word makes the lines and the row of a table cell whose paragraph mark, or the "
        "run of whose line break, is larger than its 9 pt text: marks of 11 and 20 pt, breaks "
        "of 9, 11 and 20 pt, a last paragraph's 20 pt mark, the same in the body and in a "
        f"table of the header; Liberation Sans, compatibility mode {mode}",
        body,
        mode=mode,
        run_default_fonts=" ".join(f'w:{slot}="{CELL_FONT}"'
                                   for slot in ("ascii", "hAnsi", "eastAsia", "cs")),
        headers=(header_part("header1.xml", header),),
        last_section=section(refs=(("headerReference", "default", "header1.xml"),)),
    )


# Inline VML text boxes in a paragraph with space before (#465's comment of 2026-11-09, for
# #521): E-textbox-vml's case 05 shows Word drawing such a box 6 pt higher than we do, but
# has no text on the box's line or after it on its page.
def textbox_vml_inline() -> Doc:
    box_text = para(run("Box text"))
    vml_size = "width:216pt;height:90pt"
    cases = [
        ("an inline VML text box of 216 x 90 pt, in a paragraph with 0 pt space before", 0,
         vml_box("t1", vml_size, box_text, first=True)),
        ("the same inline VML text box, in a paragraph with 12 pt space before", 12,
         vml_box("t2", vml_size, box_text)),
        ("an inline VML picture of 72 x 36 pt, in a paragraph with 12 pt space before", 12,
         vml_picture("image1.png", "p1", "width:72pt;height:36pt", first=True)),
        ("an inline DrawingML text box of 216 x 90 pt, in a paragraph with 12 pt space "
         "before (to compare)", 12, inline_box(1, 216, 90, box_text)),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), keep_next=True)
        + para(run(f"Before the object of case {n:02d} ") + obj
               + run(f" after the object of case {n:02d}."), space=spacing(before=before))
        + para(run(f"The paragraph after case {n:02d}."), space=spacing(after=12))
        for n, (label, before, obj) in enumerate(cases, 1)
    )
    return Doc(
        "E-textbox-vml-inline",
        "Where Word puts an inline VML text box in a paragraph with 0 and 12 pt space before, "
        "with text before and after it on its line and a paragraph after it, beside an inline "
        "VML picture and an inline DrawingML text box with 12 pt space before",
        body + para(run("End of the document.")),
        media=(("image1.png", grey_png(96, 48)),),
    )


# overrideTableStyleFontSizeAndJustification written off (#532): [MS-DOCX] 2.3.1 says that
# with the setting off a Normal style of 11 or 12 pt gives way to a table style's size and
# a justification of left to its justification. Each a document of its own: the table style
# is 14 pt and centred, the document defaults right-aligned, so Normal's values are its own.
def table_style_override_off(normal: int, mode: int) -> Doc:
    big = table_style(
        "Big", [],
        whole='<w:pPr><w:jc w:val="center"/></w:pPr>'
        '<w:rPr><w:sz w:val="28"/><w:szCs w:val="28"/></w:rPr>',
    )
    defaults = normal + 1
    hp = half_points(normal)
    body = table_case(
        1, f"a table in the style Big (14 pt, centred); document defaults {defaults} pt and "
        f"right-aligned, Normal {normal} pt and left-aligned; the setting "
        f"overrideTableStyleFontSizeAndJustification written 0, compatibility mode {mode}",
        styled_table("Big", named_cells(2, 2), widths=[TEXT_W // 2] * 2),
    ) + para(run("Case 02: a paragraph after the table, in Normal"))
    suffix = f"-{normal}pt" if mode == 15 else f"-{normal}pt-{mode}"
    return Doc(
        f"E-table-style-override-off{suffix}",
        f"Whether a Normal style of {normal} pt, aligned left, overrides the 14 pt and the "
        "centring of a table style when the setting overrideTableStyleFontSizeAndJustification "
        f"is written 0, in compatibility mode {mode}; and whether Word keeps the 0",
        body,
        styles=big,
        normal_props=f'<w:pPr><w:jc w:val="left"/></w:pPr>'
        f'<w:rPr><w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/></w:rPr>',
        run_default_size=defaults,
        paragraph_defaults_extra='<w:jc w:val="right"/>',
        mode=mode,
        compat_values=(("overrideTableStyleFontSizeAndJustification", 0),),
        settings_in_any_mode=mode != 15,
    )


# A cell's own margins of type nil, pct and auto over a table style's cell margins (#535):
# with no margins from a style, such a side takes the table's (E-table-cell-margins); here
# the table's are 5 pt and its style gives 15 pt, in its whole-table w:tcPr or, in case 05,
# in its firstCol conditional format.
def table_cell_margins_style() -> Doc:
    def margins(width: int, kind: str = "dxa", element: str = "w:tcMar") -> str:
        return (f"<{element}>" + "".join(cell_margin(s, width, kind) for s in SIDES)
                + f"</{element}>")

    table_mar = margins(100, element="w:tblCellMar")
    whole = table_style("Margins15", [], cell=f"<w:tcPr>{margins(300)}</w:tcPr>")
    first_col = (
        '<w:style w:type="table" w:customStyle="1" w:styleId="FirstColMargins15">'
        '<w:name w:val="FirstColMargins15"/><w:basedOn w:val="TableNormal"/><w:tblPr>'
        "<w:tblBorders>" + "".join(border(s) for s in ("top", "left", "bottom", "right",
                                                        "insideH", "insideV"))
        + "</w:tblBorders></w:tblPr>"
        f'<w:tblStylePr w:type="firstCol"><w:tcPr>{margins(300)}</w:tcPr></w:tblStylePr>'
        "</w:style>"
    )
    kinds = [("nil", 0), ("pct", 500), ("auto", 200)]
    cells = [(f"own margins of type {kind}: " + WRAPPING, margins(width, kind))
             for kind, width in kinds] + [("no margins of its own: " + WRAPPING, "")]
    body = table_case(
        1, "the table's cell margins 5 pt on every side, its style Margins15 15 pt in its "
        "whole-table w:tcPr; cells with their own margins of type nil, pct (w:w 500) and "
        "auto (w:w 200), and one without (cases 01 to 04)",
        margined_table(table_mar, cells, [TEXT_W // 4] * 4, style="Margins15"),
    ) + table_case(
        5, "the table's cell margins 5 pt, its style FirstColMargins15 15 pt in its firstCol "
        "conditional format, the first column on (w:tblLook); the first cell with its own "
        "margins of type nil, the second without",
        margined_table(table_mar, [("own margins of type nil: " + WRAPPING, margins(0, "nil")),
                                   ("second column, no margins of its own: " + WRAPPING, "")],
                       [TEXT_W // 2] * 2, style="FirstColMargins15",
                       look_attrs=look(0, 0, 1, 0, 0, 0)),
    )
    return Doc(
        "E-table-cell-margins-style",
        "A cell's own margins (w:tcMar) of type nil, pct and auto when the cell's table style "
        "gives cell margins of 15 pt, in its whole-table w:tcPr or its firstCol conditional "
        "format, and the table's are 5 pt: where each cell's text starts and ends",
        body,
        styles=whole + first_col,
    )


# Barcodes and QR codes in receipts and invoices (batch 12, the advisor's addition of
# 2026-11-10 under the maintainer's delegation): as PNG pictures, as EMF and WMF pictures
# drawn from rectangles, and as Word's DISPLAYBARCODE field. The codes are encoded here, so
# that a scanner reads the reference's pictures: Code 128 code set B (ISO/IEC 15417) and a
# QR code of version 1, error correction level M, mask 0 (ISO/IEC 18004), its encoder
# written after Project Nayuki's QR Code generator library (notice at qr_version1_m).

# The bar and space widths of the Code 128 symbols 0 to 105, and of the stop symbol (106,
# with its final bar), in modules.
CODE128 = (
    "212222 222122 222221 121223 121322 131222 122213 122312 132212 221213 221312 231212 "
    "112232 122132 122231 113222 123122 123221 223211 221132 221231 213212 223112 312131 "
    "311222 321122 321221 312212 322112 322211 212123 212321 232121 111323 131123 131321 "
    "112313 132113 132311 211313 231113 231311 112133 112331 132131 113123 113321 133121 "
    "313121 211331 231131 213113 213311 213131 311123 311321 331121 312113 312311 332111 "
    "314111 221411 431111 111224 111422 121124 121421 141122 141221 112214 112412 122114 "
    "122411 142112 142211 241211 221114 413111 241112 134111 111242 121142 121241 114212 "
    "124112 124211 411212 421112 421211 212141 214121 412121 111143 111341 131141 114113 "
    "114311 411113 411311 113141 114131 311141 411131 211412 211214 211232 2331112"
).split()
CODE128_START_B = 104


def code128_modules(value: str) -> list[bool]:
    """The modules of value in Code 128 code set B, dark ones True, with its start, check
    and stop symbols and quiet zones of 10 modules."""
    if not all(32 <= ord(c) < 127 for c in value):
        raise ValueError(f"{value!r} is not in Code 128 code set B")
    symbols = [CODE128_START_B] + [ord(c) - 32 for c in value]
    check = (symbols[0] + sum(n * v for n, v in enumerate(symbols[1:], 1))) % 103
    modules = [False] * 10
    for symbol in [*symbols, check, 106]:
        for n, width in enumerate(CODE128[symbol]):
            modules += [n % 2 == 0] * int(width)
    return modules + [False] * 10


def ean13_check(digits: str) -> str:
    """digits (12) with their EAN-13 check digit."""
    total = sum(int(d) * (3 if n % 2 else 1) for n, d in enumerate(digits))
    return digits + str((10 - total % 10) % 10)


# qr_version1_m is written after the Python version of Project Nayuki's QR Code generator
# library (python/qrcodegen.py of https://github.com/nayuki/QR-Code-generator at commit
# 777682a64202fdb837b50e351b25b7ddb27852c4): the terminator and the padding to whole bytes,
# the Reed-Solomon remainder, the finder patterns with their separators, the setting of
# function modules (put), the computation of the format bits and their placement, and the
# zigzag placement of the codewords follow that library's. THIRD-PARTY-NOTICES.md lists it.
# The library's notice:
#
# Copyright (c) Project Nayuki. (MIT License)
# https://www.nayuki.io/page/qr-code-generator-library
# 
# Permission is hereby granted, free of charge, to any person obtaining a copy of
# this software and associated documentation files (the "Software"), to deal in
# the Software without restriction, including without limitation the rights to
# use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of
# the Software, and to permit persons to whom the Software is furnished to do so,
# subject to the following conditions:
# - The above copyright notice and this permission notice shall be included in
#   all copies or substantial portions of the Software.
# - The Software is provided "as is", without warranty of any kind, express or
#   implied, including but not limited to the warranties of merchantability,
#   fitness for a particular purpose and noninfringement. In no event shall the
#   authors or copyright holders be liable for any claim, damages or other
#   liability, whether in an action of contract, tort or otherwise, arising from,
#   out of or in connection with the Software or the use or other dealings in the
#   Software.
def qr_version1_m(value: str) -> list[list[bool]]:
    """The 21 x 21 modules of a QR code of version 1, level M, mask 0, holding value in byte
    mode, without its quiet zone."""
    data = value.encode("latin-1")
    if len(data) > 14:
        raise ValueError(f"{value!r} does not fit a QR code of version 1, level M")
    bits = "0100" + f"{len(data):08b}" + "".join(f"{b:08b}" for b in data)
    bits += "0" * min(4, 128 - len(bits))
    bits += "0" * (-len(bits) % 8)
    codewords = [int(bits[i:i + 8], 2) for i in range(0, len(bits), 8)]
    codewords += [0xEC, 0x11] * ((16 - len(codewords)) // 2 + 1)
    codewords = codewords[:16]
    # Reed-Solomon over GF(256), polynomial 0x11D: the 10 error correction codewords.
    exp, log = [0] * 512, [0] * 256
    x = 1
    for i in range(255):
        exp[i], log[x] = x, i
        x <<= 1
        if x & 0x100:
            x ^= 0x11D
    for i in range(255, 512):
        exp[i] = exp[i - 255]

    def mul(a: int, b: int) -> int:
        return 0 if a == 0 or b == 0 else exp[log[a] + log[b]]

    generator = [1]
    for i in range(10):
        generator = [a ^ mul(b, exp[i]) for a, b in zip(generator + [0], [0] + generator)]
    remainder = [0] * 10
    for c in codewords:
        factor = c ^ remainder[0]
        remainder = remainder[1:] + [0]
        remainder = [r ^ mul(g, factor) for r, g in zip(remainder, generator[1:])]
    stream = codewords + remainder
    size = 21
    dark = [[False] * size for _ in range(size)]
    function = [[False] * size for _ in range(size)]

    def put(x: int, y: int, value: bool) -> None:
        dark[y][x], function[y][x] = value, True

    for cx, cy in ((3, 3), (size - 4, 3), (3, size - 4)):
        for dy in range(-4, 5):
            for dx in range(-4, 5):
                x, y = cx + dx, cy + dy
                if 0 <= x < size and 0 <= y < size:
                    ring = max(abs(dx), abs(dy))
                    put(x, y, ring not in (2, 4))
    for i in range(8, size - 8):
        put(6, i, i % 2 == 0)
        put(i, 6, i % 2 == 0)
    # Format information: level M (00), mask 0, BCH(15, 5) and the mask 0x5412.
    format_data = 0b00000
    rem = format_data
    for _ in range(10):
        rem = (rem << 1) ^ ((rem >> 9) * 0x537)
    fmt = ((format_data << 10) | rem) ^ 0x5412

    def bit(i: int) -> bool:
        return (fmt >> i) & 1 == 1

    for i in range(6):
        put(8, i, bit(i))
    put(8, 7, bit(6))
    put(8, 8, bit(7))
    put(7, 8, bit(8))
    for i in range(9, 15):
        put(14 - i, 8, bit(i))
    for i in range(8):
        put(size - 1 - i, 8, bit(i))
    for i in range(8, 15):
        put(8, size - 15 + i, bit(i))
    put(8, size - 8, True)
    n = 0
    total = len(stream) * 8
    right = size - 1
    while right >= 1:
        if right == 6:
            right = 5
        for vert in range(size):
            for j in range(2):
                x = right - j
                y = size - 1 - vert if ((right + 1) & 2) == 0 else vert
                if not function[y][x] and n < total:
                    dark[y][x] = (stream[n >> 3] >> (7 - (n & 7))) & 1 == 1
                    n += 1
        right -= 2
    for y in range(size):
        for x in range(size):
            if not function[y][x] and (x + y) % 2 == 0:
                dark[y][x] = not dark[y][x]
    return dark


def with_quiet_zone(rows: list[list[bool]], width: int) -> list[list[bool]]:
    blank = [False] * (len(rows[0]) + 2 * width)
    return ([blank] * width + [[False] * width + r + [False] * width for r in rows]
            + [blank] * width)


def bitmap_png(rows: list[list[bool]], scale: int) -> bytes:
    """An 8-bit greyscale PNG of rows (dark modules True, black on white), each module
    scale pixels square, in stored deflate blocks as grey_png's."""
    def chunk(kind: bytes, data: bytes) -> bytes:
        return (struct.pack(">I", len(data)) + kind + data
                + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF))

    lines = b""
    for row in rows:
        line = b"\x00" + b"".join(bytes([0 if d else 255]) * scale for d in row)
        lines += line * scale
    header = struct.pack(">IIBBBBB", len(rows[0]) * scale, len(rows) * scale, 8, 0, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", stored_zlib(lines)) + chunk(b"IEND", b""))


def dark_rectangles(rows: list[list[bool]]) -> list[tuple[int, int, int, int]]:
    """The dark modules of rows as rectangles (left, top, right, bottom) in modules, each
    run of dark modules of a row one rectangle."""
    rects = []
    for y, row in enumerate(rows):
        x = 0
        while x < len(row):
            if row[x]:
                end = x
                while end < len(row) and row[end]:
                    end += 1
                rects.append((x, y, end, y + 1))
                x = end
            else:
                x += 1
    return rects


def emf_record(kind: int, payload: bytes) -> bytes:
    return struct.pack("<II", kind, 8 + len(payload)) + payload


def emf_file(records: list[bytes], width: int, height: int, handles: int, per_inch: int = 1200,
             device: tuple[int, int, int, int] = (9600, 7200, 203, 152)) -> bytes:
    """An EMF picture ([MS-EMF]) of width x height device pixels, per_inch of them to the inch,
    that these records draw; EMR_EOF and the header are added. handles is the header's count of
    objects, index 0 among them, device the size of the device in pixels and in millimetres (as
    it stands, 9600 x 7200 pixels on 203 x 152 mm: about 1200 an inch)."""
    records = [*records, emf_record(14, struct.pack("<III", 0, 16, 20))]  # EMR_EOF
    body = b"".join(records)
    frame = (0, 0, round(width * 2540 / per_inch), round(height * 2540 / per_inch))
    header_size = 88
    total = header_size + len(body)
    header = struct.pack(
        "<II4i4iIIIIHHIII2i2i", 1, header_size, 0, 0, width - 1, height - 1, *frame,
        0x464D4520, 0x10000, total, len(records) + 1, handles, 0, 0, 0, 0, *device,
    )
    return header + body


def emf_picture(rows: list[list[bool]], module_px: int) -> bytes:
    """An EMF picture of rows, black rectangles on no background, each module module_px device
    pixels square, the device 1200 pixels an inch."""
    # EMR_CREATEBRUSHINDIRECT (39) of index 1, solid black; select it and the null pen
    # (stock object 8 | 0x80000000), so that a rectangle fills its box alone.
    records = [emf_record(39, struct.pack("<IIII", 1, 0, 0x000000, 0)),
               emf_record(37, struct.pack("<I", 1)),
               emf_record(37, struct.pack("<I", 0x80000008))]
    for left, top, right, bottom in dark_rectangles(rows):
        # EMR_RECTANGLE (43): without a pen it fills up to, not including, right and
        # bottom, so they are one past the last pixel.
        records.append(emf_record(43, struct.pack("<iiii", left * module_px, top * module_px,
                                                  right * module_px + 1,
                                                  bottom * module_px + 1)))
    return emf_file(records, len(rows[0]) * module_px, len(rows) * module_px, handles=2)


def wmf_record(function: int, *words: int) -> bytes:
    return struct.pack(f"<IH{len(words)}H", 3 + len(words), function, *(w & 0xFFFF for w in words))


def wmf_file(records: list[bytes], width: int, height: int, objects: int) -> bytes:
    """A placeable WMF picture ([MS-WMF]) of width x height twips (1440 to the inch) that these
    records draw, with so many objects at once; the window, META_EOF and the headers are
    added."""
    records = [wmf_record(0x020B, 0, 0),  # META_SETWINDOWORG y, x
               wmf_record(0x020C, height, width),  # META_SETWINDOWEXT y, x
               *records, wmf_record(0x0000)]  # META_EOF
    body = b"".join(records)
    words = (18 + len(body)) // 2
    largest = max(len(r) for r in records) // 2
    header = struct.pack("<HHHIHIH", 1, 9, 0x0300, words, objects, largest, 0)
    placeable = struct.pack("<IHhhhhHI", 0x9AC6CDD7, 0, 0, 0, width, height, 1440, 0)
    checksum = 0
    for (word,) in struct.iter_unpack("<H", placeable[:20]):
        checksum ^= word
    return placeable + struct.pack("<H", checksum) + header + body


def wmf_picture(rows: list[list[bool]], module_twips: int) -> bytes:
    """A placeable WMF picture of rows, black rectangles, each module module_twips twips
    square."""
    records = [wmf_record(0x02FC, 0, 0, 0, 0),  # META_CREATEBRUSHINDIRECT solid, black, hatch
               wmf_record(0x012D, 0),  # META_SELECTOBJECT the brush
               wmf_record(0x02FA, 5, 0, 0, 0, 0),  # META_CREATEPENINDIRECT PS_NULL, width, black
               wmf_record(0x012D, 1)]  # META_SELECTOBJECT the pen
    for left, top, right, bottom in dark_rectangles(rows):
        # META_RECTANGLE bottom, right, top, left; one past, as a null pen leaves out.
        records.append(wmf_record(0x041B, bottom * module_twips + 1, right * module_twips + 1,
                                  top * module_twips, left * module_twips))
    return wmf_file(records, len(rows[0]) * module_twips, len(rows) * module_twips, objects=2)


BARCODE_TEXT = "OW-2026-0001"
QR_TEXT = "INV-2026-0001"
EAN_DIGITS = ean13_check("590123412345")


def barcode_rows() -> list[list[bool]]:
    """The Code 128 barcode of BARCODE_TEXT, 40 modules tall."""
    return [code128_modules(BARCODE_TEXT)] * 40


def qr_rows() -> list[list[bool]]:
    """The QR code of QR_TEXT with its quiet zone of 4 modules."""
    return with_quiet_zone(qr_version1_m(QR_TEXT), 4)


def barcode_pictures() -> Doc:
    bars, qr = barcode_rows(), qr_rows()
    bar_w, bar_h = len(bars[0]) * 1.5, len(bars) * 1.5  # 1.5 pt a module
    qr_side = len(qr) * 3.0  # 3 pt a module
    media = (
        ("image1.png", bitmap_png(bars, 2)),
        ("image2.png", bitmap_png(qr, 4)),
        ("image3.emf", emf_picture(bars, 20)),
        ("image4.emf", emf_picture(qr, 20)),
        ("image5.wmf", wmf_picture(bars, 30)),
        ("image6.wmf", wmf_picture(qr, 60)),
    )

    def picture(n: int, name: str, width: float, height: float) -> str:
        return picture_run(inline_drawing(n, width, height, drawing_picture(name, width, height)))

    cases = [
        (f"a Code 128 barcode of {BARCODE_TEXT}, a PNG picture, inline",
         picture(1, "image1.png", bar_w, bar_h)),
        (f"a QR code of {QR_TEXT}, a PNG picture, inline", picture(2, "image2.png", qr_side,
                                                                   qr_side)),
        ("the same Code 128 barcode, an EMF picture of black rectangles, inline",
         picture(3, "image3.emf", bar_w, bar_h)),
        ("the same QR code, an EMF picture of black rectangles, inline",
         picture(4, "image4.emf", qr_side, qr_side)),
        ("the same Code 128 barcode, a WMF picture of black rectangles, inline",
         picture(5, "image5.wmf", bar_w, bar_h)),
        ("the same QR code, a WMF picture of black rectangles, inline",
         picture(6, "image6.wmf", qr_side, qr_side)),
        ("the Code 128 barcode as a PNG picture in a VML w:pict, inline",
         vml_picture("image1.png", "b1", f"width:{bar_w:g}pt;height:{bar_h:g}pt",
                     first=True)),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), keep_next=True, space=spacing(before=12))
        + para(run("Total due: 125.00 ") + obj + run(" Thank you."))
        for n, (label, obj) in enumerate(cases, 1)
    )
    return Doc(
        "E-barcode-pictures",
        f"Where and how Word draws a Code 128 barcode ({BARCODE_TEXT}) and a QR code "
        f"({QR_TEXT}) inline in a line of text, as PNG, EMF and WMF pictures (DrawingML) and "
        "as a PNG in VML, as receipts and invoices hold them",
        body + para(run("End of the document.")),
        media=media,
    )


def barcode_fields() -> Doc:
    def field(code: str) -> str:
        # The field's code and an empty result, as a document written by another
        # application holds it: whether Word draws the code from it.
        return ('<w:r><w:fldChar w:fldCharType="begin"/></w:r>'
                f"<w:r><w:instrText xml:space=\"preserve\"> {escape(code)} </w:instrText></w:r>"
                '<w:r><w:fldChar w:fldCharType="separate"/></w:r>'
                '<w:r><w:fldChar w:fldCharType="end"/></w:r>')

    cases = [
        (f'DISPLAYBARCODE "{QR_TEXT}" QR \\q 1 (error correction level M)',
         f'DISPLAYBARCODE "{QR_TEXT}" QR \\q 1'),
        (f'DISPLAYBARCODE "{BARCODE_TEXT}" CODE128 \\t (with its text)',
         f'DISPLAYBARCODE "{BARCODE_TEXT}" CODE128 \\t'),
        (f'DISPLAYBARCODE "{EAN_DIGITS}" EAN13 \\t (with its text)',
         f'DISPLAYBARCODE "{EAN_DIGITS}" EAN13 \\t'),
        (f'DISPLAYBARCODE "{BARCODE_TEXT}" CODE128 \\h 720 (half an inch tall)',
         f'DISPLAYBARCODE "{BARCODE_TEXT}" CODE128 \\h 720'),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: the field {label}, its result empty"), keep_next=True,
             space=spacing(before=12))
        + para(run("Total due: 125.00 ") + field(code) + run(" Thank you."))
        for n, (label, code) in enumerate(cases, 1)
    )
    return Doc(
        "E-barcode-field",
        "What Word draws for its DISPLAYBARCODE field with an empty result: a QR code, a Code "
        "128 barcode and an EAN-13 barcode with their text, and a Code 128 barcode half an "
        "inch tall, each in a line of text",
        body + para(run("End of the document.")),
    )


# Cut lines between the parts of a receipt or an invoice (batch 12, the advisor's addition of
# 2026-11-10 under the maintainer's delegation), in every way Word users draw them. Each
# case's line lies between a paragraph of the part above and one of the part below.
def cut_line_case(n: int, label: str, line: str) -> str:
    return (para(run(f"Case {n:02d}: {label}"), keep_next=True, space=spacing(before=12))
            + para(run(f"Part A of case {n:02d}, above the line."), keep_next=True)
            + line + para(run(f"Part B of case {n:02d}, below the line.")))


def bottom_border(style: str, size: int, space: int = 1, color: str = "000000",
                  side: str = "bottom") -> str:
    return (f'<w:pBdr><w:{side} w:val="{style}" w:sz="{size}" w:space="{space}" '
            f'w:color="{color}"/></w:pBdr>')


def cut_lines_text() -> Doc:
    width = TEXT_W
    cases = [
        (f"a bottom border {style} of {size / 8:g} pt on a paragraph of its own",
         para(run(f"Cut line {style}"), borders=bottom_border(style, size)))
        for style, size in (("single", 4), ("thick", 12), ("double", 4), ("dashed", 4),
                            ("dotted", 4), ("dashSmallGap", 4))
    ] + [
        ("a top border single of 0.5 pt on the paragraph below the line",
         para(run("Cut line on top"), borders=bottom_border("single", 4, side="top"))),
        ("an empty paragraph with the bottom border Word's AutoFormat gives a line typed as "
         "--- (single, 0.75 pt, 1 pt from the text, automatic colour)",
         para(borders=bottom_border("single", 6, color="auto"))),
        ("an empty paragraph with the bottom border Word's AutoFormat gives a line typed as "
         "=== (double, 0.75 pt, 1 pt from the text, automatic colour)",
         para(borders=bottom_border("double", 6, color="auto"))),
        ("a line of hyphens and spaces typed across the column",
         para(run("- " * 76))),
        ("a pair of scissors (U+2702) and a line of hyphens and spaces across the column",
         para(run("✂ " + "- " * 73))),
        ("a line of underscores typed across the column", para(run("_" * 80))),
    ] + [
        (f"a right tab at the right margin with the leader {leader}, after the words Cut here",
         para(run("Cut here") + tab(), tabs=[("right", width, leader)]))
        for leader in ("hyphen", "dot", "underscore")
    ]
    return Doc(
        "E-cut-lines-text",
        "How Word draws cut lines between the parts of a receipt made of text: bottom borders "
        "single, thick, double, dashed, dotted and dashSmallGap, a top border, the borders "
        "AutoFormat gives --- and ===, lines of hyphens, of scissors and hyphens and of "
        "underscores, and right tabs with hyphen, dot and underscore leaders",
        "".join(cut_line_case(n, label, line) for n, (label, line) in enumerate(cases, 1))
        + para(run("End of the document.")),
    )


# The horizontal line Word inserts from Borders, Horizontal Line: a VML rectangle that is a
# rule (o:hr), as Word writes it.
def vml_rule(shape_id: str, style: str, extra: str = "") -> str:
    return (f'<w:r><w:pict><v:rect id="{shape_id}" style="{style}"{extra} o:hralign="center" '
            'o:hrstd="t" o:hr="t" fillcolor="#a0a0a0" stroked="f"/></w:pict></w:r>')


def drawing_line(width: float, dashed: bool) -> str:
    """The graphic of a straight line (wps:wsp of preset geometry line, a connector as Word
    writes a drawn line) width pt long, black, 1 pt wide, solid or dashed."""
    dash = '<a:prstDash val="dash"/>' if dashed else ""
    return graphic(
        WPS_NS,
        "<wps:wsp><wps:cNvCnPr/><wps:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/>"
        f'<a:ext cx="{emu(width)}" cy="0"/></a:xfrm><a:prstGeom prst="line"><a:avLst/>'
        f'</a:prstGeom><a:ln w="12700"><a:solidFill><a:srgbClr val="000000"/></a:solidFill>'
        f"{dash}</a:ln></wps:spPr><wps:bodyPr/></wps:wsp>",
    )


def vml_line(shape_id: str, dashed: bool, floating: bool) -> str:
    style = (' style="position:absolute;z-index:1;mso-position-horizontal-relative:margin;'
             'mso-position-vertical-relative:text"' if floating else "")
    dash = '<v:stroke dashstyle="dash"/>' if dashed else ""
    wrap = '<w10:wrap type="none"/>' if floating else ""
    return (f'<w:r><w:pict><v:line id="{shape_id}"{style} from="0,6pt" to="432pt,6pt" '
            f'strokeweight="1pt">{dash}{wrap}</v:line></w:pict></w:r>')


def cut_lines_shapes() -> Doc:
    def inline_line(n: int, dashed: bool) -> str:
        return shape_run(inline_drawing(n, 432, 0, drawing_line(432, dashed)))

    def floating_line(n: int, dashed: bool) -> str:
        return shape_run(anchored_drawing(n, 432, 0, drawing_line(432, dashed),
                                          across=("margin", 0), down=("paragraph", 6)))

    cases = [
        ("the horizontal line Word inserts from Borders, Horizontal Line: a VML rectangle with "
         "o:hr, the column's width, 1.5 pt tall, grey",
         para(vml_rule("_x0000_i1025", "width:0;height:1.5pt"))),
        ("the same horizontal line at half the column's width (o:hrpct 500), centred",
         para(vml_rule("_x0000_i1026", "width:225.65pt;height:1.5pt", ' o:hrpct="500"'))),
        ("an inline DrawingML line of 432 pt, 1 pt, solid", para(inline_line(1, False))),
        ("an inline DrawingML line of 432 pt, 1 pt, dashed", para(inline_line(2, True))),
        ("a floating DrawingML line of 432 pt, 1 pt, solid, 6 pt below the paragraph's top, "
         "not wrapped, in an empty paragraph", para(floating_line(3, False))),
        ("a floating DrawingML line of 432 pt, 1 pt, dashed, 6 pt below the paragraph's top, "
         "not wrapped, in an empty paragraph", para(floating_line(4, True))),
        ("an inline VML line (v:line) of 432 pt, 1 pt, solid",
         para(vml_line("l1", False, False))),
        ("an inline VML line of 432 pt, 1 pt, dashed", para(vml_line("l2", True, False))),
        ("a floating VML line of 432 pt, 1 pt, solid, 6 pt below the paragraph's top, not "
         "wrapped, in an empty paragraph", para(vml_line("l3", False, True))),
        ("a floating VML line of 432 pt, 1 pt, dashed, 6 pt below the paragraph's top, not "
         "wrapped, in an empty paragraph", para(vml_line("l4", True, True))),
    ]
    return Doc(
        "E-cut-lines-shapes",
        "How Word draws cut lines between the parts of a receipt made of shapes: the "
        "horizontal line it inserts from Borders (VML o:hr) at full and half width, DrawingML "
        "lines inline and floating, solid and dashed, and VML lines (v:line) inline and "
        "floating, solid and dashed",
        "".join(cut_line_case(n, label, line) for n, (label, line) in enumerate(cases, 1))
        + para(run("End of the document.")),
    )


# Libre Barcode 128 (tests/fonts-word/libre-barcode-128, installed for Word): a font whose
# glyphs are the Code 128 symbols. Its character map, read from the font: symbol v below
# 95 is the character U+0020 + v, and symbol v of 95 and above the character U+0064 + v,
# from U+00C3 to the stop symbol's U+00CE; the start symbol of code set B is U+00CC.
# Symbol 0 is written as U+00C2, the other character the font has for it: U+0020 maps to
# the glyph space, which has no outline, and the font draws symbol 0 for it only through
# its calt lookup (space to uni00C2.code.space), which a renderer that does not apply calt
# leaves out.
BARCODE_FONT = "Libre Barcode 128"


def code128_font_text(value: str) -> str:
    """The characters that draw value's Code 128 barcode (code set B) in BARCODE_FONT: the
    start symbol, the value, the check symbol and the stop symbol."""
    if not all(32 <= ord(c) < 127 for c in value):
        raise ValueError(f"{value!r} is not in Code 128 code set B")
    symbols = [CODE128_START_B] + [ord(c) - 32 for c in value]
    check = (symbols[0] + sum(n * v for n, v in enumerate(symbols[1:], 1))) % 103

    def char(v: int) -> str:
        return "Â" if v == 0 else chr(32 + v) if v < 95 else chr(100 + v)

    return "".join(char(v) for v in [*symbols, check, 106])


def barcode_font() -> Doc:
    bars = code128_font_text(BARCODE_TEXT)
    cases = [
        (f"the Code 128 barcode of {BARCODE_TEXT} in {BARCODE_FONT} at 36 pt, a paragraph of "
         "its own, its text below it in Calibri",
         para(run(bars, BARCODE_FONT, 36)) + para(run(BARCODE_TEXT))),
        (f"the same barcode in {BARCODE_FONT} at 24 pt, inline in a line of text",
         para(run("Total due: 125.00 ") + run(bars, BARCODE_FONT, 24) + run(" Thank you."))),
        ("the same characters in Calibri, 11 pt: the text the barcode is made of",
         para(run(bars))),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), keep_next=True, space=spacing(before=12)) + content
        for n, (label, content) in enumerate(cases, 1)
    )
    return Doc(
        "E-barcode-font",
        f"How Word draws a Code 128 barcode ({BARCODE_TEXT}) set in the barcode font "
        f"{BARCODE_FONT}: at 36 pt in a paragraph of its own and at 24 pt inline in a line of "
        "text, and the same characters in Calibri",
        body + para(run("End of the document.")),
    )


# Batch 13. Where and when Word cuts a header or footer that leaves the body no room (#548).
# The references of E-header-no-room, E-header-taller-than-page and E-header-cut show Word
# cutting only where the uncut header and footer leave the body less room than a line, and
# then drawing the whole lines of each within 0.4 of the page's height. Each document asks
# one of the questions they leave open; every case is a section of its own, its header and
# footer 35.4 pt from the edge unless its label says otherwise.
A3 = (16838, 23811)


def exact_lines_para(prefix: str, count: int, height: float = 12) -> str:
    """One paragraph of count lines <prefix> line 1 ... of exact height pt."""
    values = [f"{prefix} line {n}" for n in range(1, count + 1)]
    return para(lines(values), space=spacing(line=("exact", height)))


def cut_sections(cases: list[tuple[str, str, str, dict]], body_line: float = 12,
                 empty_footers: bool = False) -> tuple[str, tuple[tuple[str, str], ...], str]:
    """The body, header and footer parts and last section of cases given as (label, header
    paragraphs, footer paragraphs or "", options of section()): a section each, its label
    the one line of its body, of exact body_line pt: short enough to fit the section's
    width, so that the body asks for one line of room. With empty_footers, a case without a
    footer gets an empty one of its own, since a section without a footer reference shows
    the previous section's (ECMA-376 Part 1, §17.10.5)."""
    body, parts, last = "", [], ""
    for n, (label, header, footer, options) in enumerate(cases, 1):
        refs = [("headerReference", "default", f"header{n}.xml")]
        parts.append(header_part(f"header{n}.xml", header))
        if footer or empty_footers:
            refs.append(("footerReference", "default", f"footer{n}.xml"))
            parts.append(header_part(f"footer{n}.xml", footer or page_para()))
        last = section(refs=tuple(refs), **options)
        body += para(run(f"Case {n:02d}: {label}"), space=spacing(line=("exact", body_line)),
                     sect=None if n == len(cases) else last)
    return body, tuple(parts), last


def header_cut_threshold(body_line: int) -> Doc:
    # On A5 (595.3 pt) a header of n lines of 12 pt leaves the body 487.9 - 12n pt above the
    # bottom margin of 72 pt: 199.9 pt for 24 lines, 19.9 pt for 39 and 7.9 pt for 40.
    cases = [(f"header of {count} lines, {487.9 - 12 * count:.1f} pt left",
              exact_lines_para("header", count), "", {"size": A5})
             for count in range(24, 41)]
    body, parts, last = cut_sections(cases, body_line)
    suffix = "" if body_line == 12 else f"-{body_line}"
    return Doc(
        f"E-header-cut-threshold{suffix}",
        "From which height on Word cuts a header that leaves the body little room: headers "
        f"of 24 to 40 lines of 12 pt on A5, a line more in each section, over body lines of "
        f"exact {body_line} pt, without a footer",
        body,
        headers=parts,
        last_section=last,
    )


def header_cut_distance() -> Doc:
    # The header ends 396 pt from the edge with no distance and 33 lines, 420 pt with 35, and
    # 468 pt 72 pt from the edge; the footer of 33 lines starts 410.5 pt from the top, so the
    # first leaves the body 14.5 pt, more than a line, and the others none.
    footer_top = (PAGE_H - 708) / 20 - 12 * 33
    cases = []
    for count, distance in ((33, 0), (35, 0), (33, 72)):
        room = max(0.0, footer_top - distance - 12 * count)
        cases.append((f"header of {count} lines {distance} pt from the edge, footer of 33, "
                      f"{room:.1f} pt left",
                      exact_lines_para("header", count), exact_lines_para("footer", 33),
                      {"header_distance": twips(distance)}))
    body, parts, last = cut_sections(cases)
    return Doc(
        "E-header-cut-distance",
        "Whether the height to which Word cuts a header is 0.4 of the page or ends at a "
        "distance from the top edge: headers of 33 and 35 lines with no distance from the "
        "edge and of 33 lines 72 pt from it, each over a footer of 33 lines, which leave the "
        "body 14.5, 0 and 0 pt",
        body,
        headers=parts,
        last_section=last,
    )


def header_cut_page_sizes() -> Doc:
    cases = [(f"header and footer of {count} lines each, on {name}",
              exact_lines_para("header", count), exact_lines_para("footer", count),
              {"size": size})
             for name, count, size in (("Letter", 40, LETTER), ("A3", 50, A3))]
    body, parts, last = cut_sections(cases)
    return Doc(
        "E-header-cut-page-sizes",
        "How many lines Word keeps of a header and a footer that leave the body no room on a "
        "Letter page (40 lines each) and on an A3 page (50 lines each)",
        body,
        headers=parts,
        last_section=last,
    )


def header_cut_line_heights() -> Doc:
    # 30, 60 and 32 lines: 480 pt each, past the footer of 33 lines; 0.4 of A4 is 336.8 pt,
    # 21 lines of 16 pt, 42 of 8 pt, and 22 of 15 pt with the 23rd across it.
    cases = [(f"header of {count} lines of exact {height} pt, footer of 33 lines",
              exact_lines_para("header", count, height),
              exact_lines_para("footer", 33), {})
             for count, height in ((30, 16), (60, 8), (32, 15))]
    body, parts, last = cut_sections(cases)
    return Doc(
        "E-header-cut-line-heights",
        "Whether Word cuts a header that leaves the body no room after a number of lines or "
        "at a height: lines of exact 16, 8 and 15 pt, over a footer of 33 lines of 12 pt",
        body,
        headers=parts,
        last_section=last,
    )


def header_table_rows(count: int, height: float) -> str:
    """A one-column table of count rows of exact height pt, each reading header row k."""
    rows = [([cell(para(run(f"header row {k}"), space=spacing(line=("exact", 12))))],
             f'<w:trHeight w:val="{twips(height)}" w:hRule="exact"/>')
            for k in range(1, count + 1)]
    return rule_table(rows, [TEXT_W], tbl_w=(TEXT_W, "dxa"), fixed=True)


def header_cut_table() -> Doc:
    # 10 lines and 30 rows of 12 pt end 515.4 pt from the edge, past the footer of 33 lines;
    # 0.4 of A4 (336.8 pt from the header's top) falls in row 19, after 18 whole rows.
    header = (exact_lines_para("header", 10) + header_table_rows(30, 12)
              + page_para(run("header line after the table")))
    cases = [("header of 10 lines and 30 table rows of 12 pt, footer of 33 lines", header,
              exact_lines_para("footer", 33), {})]
    body, parts, last = cut_sections(cases)
    return Doc(
        "E-header-cut-table",
        "Whether Word cuts the rows of a table in a header that leaves the body no room as "
        "it cuts lines: 10 lines, then a table of 30 rows of exact 12 pt, over a footer of "
        "33 lines",
        body,
        headers=parts,
        last_section=last,
    )


def header_cut_first_line() -> Doc:
    # A first line or row of 400 pt is taller than 0.4 of A4 (336.8 pt); header and footer
    # each hold one, then a line or a second row of 12 pt, and leave the body no room. The
    # second row tells keeping the first table from keeping its first row.
    def tall_line(kind: str) -> str:
        return (para(run(f"{kind} line 1, exact 400 pt"), space=spacing(line=("exact", 400)))
                + page_para(run(f"{kind} line 2")))

    def tall_row(kind: str) -> str:
        rows = [([cell(page_para(run(f"{kind} row 1, exact 400 pt")))],
                 '<w:trHeight w:val="8000" w:hRule="exact"/>'),
                ([cell(page_para(run(f"{kind} row 2, exact 12 pt")))],
                 '<w:trHeight w:val="240" w:hRule="exact"/>')]
        return (rule_table(rows, [TEXT_W], tbl_w=(TEXT_W, "dxa"), fixed=True)
                + page_para(run(f"{kind} line after the table")))

    cases = [
        ("header and footer of a 400 pt line, then a 12 pt line", tall_line("header"),
         tall_line("footer"), {}),
        ("header and footer of a table of a 400 pt row and a 12 pt row", tall_row("header"),
         tall_row("footer"), {}),
    ]
    body, parts, last = cut_sections(cases)
    return Doc(
        "E-header-cut-first-line",
        "What Word keeps of a header and a footer that leave the body no room when their "
        "first line, or their first table's row, is taller than 0.4 of the page: a line of "
        "exact 400 pt followed by a line, and a table of a row of exact 400 pt and a row of "
        "12 pt followed by a line",
        body,
        headers=parts,
        last_section=last,
    )


def header_cut_margins() -> Doc:
    # Fixed body edges 420 and 415 pt from the top and bottom (negative margins) leave the
    # body 6.9 pt on A4; a header of 30 lines ends 395.4 pt from the top, above the body,
    # and is taller than 0.4 of the page, one of 10 lines is not.
    margins = (-twips(420), -twips(415))
    cases = [(f"fixed margins 420 and 415 pt (6.9 pt left), header of {count} lines",
              exact_lines_para("header", count), "", {"margins": margins})
             for count in (30, 10)]
    body, parts, last = cut_sections(cases)
    return Doc(
        "E-header-cut-margins",
        "Whether Word cuts a header when the page's fixed margins alone leave the body less "
        "room than a line: a header of 30 lines, taller than 0.4 of the page, and one of 10, "
        "each ending above the body",
        body,
        headers=parts,
        last_section=last,
    )


# Rows of exact height whose cells have top or bottom margins (#461): E-table-row-exact-cut
# shows Word drawing a row of exact 40 pt 50 pt tall when its first cell has top and bottom
# margins of 10 pt and holds more text than fits; each case changes one of those.
def table_row_exact_margins() -> Doc:
    def exact_table(content: str, tc_pr: str = "", cell_margins: str | None = None) -> str:
        options = {} if cell_margins is None else {"cell_margins": cell_margins}
        return rule_table(
            [row_cells(["r1c1", "r1c2", "r1c3"]),
             ([cell(content, tc_pr), cell(para(run("r2c2"))), cell(para(run("r2c3")))],
              '<w:trHeight w:val="800" w:hRule="exact"/>'),
             row_cells(["r3c1", "r3c2", "r3c3"])],
            EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True, border_eighths=12, **options,
        )

    def tc_mar(**sides: int) -> str:
        return "<w:tcMar>" + "".join(cell_margin(side, twips(points), "dxa")
                                     for side, points in sides.items()) + "</w:tcMar>"

    table_mar = (cell_margin("top", twips(10), "dxa") + '<w:left w:w="108" w:type="dxa"/>'
                 + cell_margin("bottom", twips(10), "dxa") + '<w:right w:w="108" w:type="dxa"/>')
    six = numbered_lines("Cut", 6)
    cases = [
        ("its first cell has top and bottom margins of 10 pt and holds one line, which fits",
         exact_table(para(run("One line")), tc_mar(top=10, bottom=10))),
        ("its first cell has a top margin of 10 pt and holds 6 lines",
         exact_table(six, tc_mar(top=10))),
        ("its first cell has a bottom margin of 10 pt and holds 6 lines",
         exact_table(six, tc_mar(bottom=10))),
        ("the table's cell margins are 10 pt at the top and bottom; its first cell holds 6 "
         "lines", exact_table(six, cell_margins=table_mar)),
        ("the table's cell margins are 10 pt at the top and bottom; its first cell holds one "
         "line, which fits", exact_table(para(run("One line")), cell_margins=table_mar)),
        ("no margins at the top or bottom; its first cell holds 6 lines", exact_table(six)),
    ]
    body = "".join(table_case(n, f"row 2 is exactly 40 pt high; {label}", xml)
                   for n, (label, xml) in enumerate(cases, 1))
    return Doc(
        "E-table-row-exact-margins",
        "How tall Word draws a row of exact height 40 pt whose cells have top or bottom "
        "margins: the cell's own margins at the top and bottom, at the top only and at the "
        "bottom only, and the table's, with text that fits and text taller than the row",
        body + para(run("End of the document.")),
    )


# w:sym in fonts that are no symbol fonts (#566): E-soft-hyphen-font shows Word drawing a
# w:sym of Noto Sans with code F0AD as Noto Sans's missing-glyph box, not as the soft hyphen
# of its low byte. Each case puts the w:sym in a run of its own between two halves in
# Calibri, as E-soft-hyphen-font does.
def sym_plain_font() -> Doc:
    half = "Hamburgefontsiv"
    noto = "Noto Sans"
    cases = [
        ("a w:sym of Noto Sans F041, a code U+F000 above A, which Noto Sans has",
         sym("F041", noto), None),
        ("a w:sym of Noto Sans F0E9, a code U+F000 above é", sym("F0E9", noto), None),
        ("a w:sym of Noto Sans F0B7, the bullet code of symbol fonts", sym("F0B7", noto), None),
        ("a w:sym of Noto Sans 0041, the code of A", sym("0041", noto), None),
        ("a w:sym of Noto Sans 00E9, the code of é", sym("00E9", noto), None),
        ("a w:sym of Noto Sans 00AD, the soft hyphen, in the middle of a line",
         sym("00AD", noto), None),
        ("a w:sym of Noto Sans 00AD at the end of a line, in a paragraph 150 pt wide",
         sym("00AD", noto), NARROW),
        ("a w:sym of Liberation Sans F0B7, the bullet code in another font that is no symbol "
         "font", sym("F0B7", "Liberation Sans"), None),
        ("a w:sym of Noto Sans 000D, a control code Noto Sans maps", sym("000D", noto), None),
        ("a w:sym of Noto Sans 0009, a control code Noto Sans does not map",
         sym("0009", noto), None),
    ]
    body = ""
    for n, (label, middle, ind) in enumerate(cases, 1):
        body += para(run(f"Case {n:02d}: {label}:"))
        body += para(run(half) + middle + run(half), ind=ind)
    return Doc(
        "E-sym-plain-font",
        "How Word draws a w:sym in fonts that are no symbol fonts, Noto Sans and Liberation "
        "Sans: codes U+F000 above letters they have and the bullet code F0B7, codes below "
        "U+0100, the soft hyphen 00AD in the middle and at the end of a line, and the control "
        "codes 000D and 0009, each between two halves in Calibri",
        body,
    )


# Greek in capitals and small capitals (#555): the reference of
# business/form-ec-state-aid-notification-el shows Word dropping the tonos in small
# capitals. Every case is a paragraph in Noto Sans, labelled in Calibri above it.
GREEK_TONOS = "άέήίόύώ ΐΰ ϊϋ Μάιος"
GREEK_COMBINING = "άέήίόύώ Μάιος"
GREEK_CAPITALS = "ΆΈΉΊΌΎΏ Άλλες"
GREEK_POLYTONIC = "ἄ ῆ ὦ ἄλλος"
CAPS, SMALL_CAPS = "<w:caps/>", "<w:smallCaps/>"


def greek_run(value: str, toggles: str, lang: str | None = None) -> str:
    """value in Noto Sans 11 pt with the toggles, in the language lang when given (w:lang
    goes after the size, in the schema's order)."""
    props = rpr("Noto Sans", 11, toggles)
    if lang:
        props = props.replace("</w:rPr>", f'<w:lang w:val="{lang}"/></w:rPr>')
    return f"<w:r>{props}{text(value)}</w:r>"


def greek_caps() -> Doc:
    cases = [
        ("Greek letters with tonos and dialytika, and Μάιος, in w:caps", GREEK_TONOS, CAPS, None),
        ("the same in w:smallCaps", GREEK_TONOS, SMALL_CAPS, None),
        ("the tonos as a combining U+0301 after each letter, in w:caps", GREEK_COMBINING, CAPS,
         None),
        ("the same in w:smallCaps", GREEK_COMBINING, SMALL_CAPS, None),
        ("capitals typed with their tonos, in w:caps", GREEK_CAPITALS, CAPS, None),
        *[(f"case 0{k}'s text with w:lang {lang}", value, toggles, lang)
          for lang in ("el-GR", "en-US")
          for k, value, toggles in ((1, GREEK_TONOS, CAPS), (2, GREEK_TONOS, SMALL_CAPS),
                                    (5, GREEK_CAPITALS, CAPS))],
        ("polytonic letters in w:caps", GREEK_POLYTONIC, CAPS, None),
        ("the same in w:smallCaps", GREEK_POLYTONIC, SMALL_CAPS, None),
    ]
    body = "".join(para(run(f"Case {n:02d}: {label}")) + para(greek_run(value, toggles, lang))
                   for n, (label, value, toggles, lang) in enumerate(cases, 1))
    return Doc(
        "E-greek-caps",
        "How Word writes Greek in w:caps and w:smallCaps: letters with tonos and dialytika, "
        "the tonos as a combining character, capitals typed with it, the same with w:lang "
        "el-GR and en-US, and polytonic letters, in Noto Sans",
        body,
    )


# Paragraph marks larger than the text in table cells, two cases #537 adds after batch 12:
# a cell holding only an inline picture (the pictures in the cells of
# business/form-gsa-reseller-form sit lower in Word than in our layout), and an 8 pt line
# beside vertically merged cells (generated/invoice-ru, whose 9 pt mark adds nothing there).
def cell_mark_height_picture() -> Doc:
    def picture(n: int) -> str:
        return picture_run(inline_drawing(n, 40, 20, drawing_picture("image1.png", 40, 20)))

    sizes = (9, 11, 20)
    cells = [cell(para(picture(k), mark=sized(size))) for k, size in enumerate(sizes, 1)]
    body = (
        para(run("Case 01: one row of three cells, each holding only an inline picture 20 pt "
                 "tall, its paragraph mark 9, 11 (the document default) and 20 pt"))
        + rule_table([cells], EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True)
        + para(run("The paragraph after the table of case 01."))
        + para(run("Case 02: the same three pictures in paragraphs of the body"))
        + "".join(para(picture(k + 3), mark=sized(size)) for k, size in enumerate(sizes, 1))
        + para(run("End of the document."))
    )
    return Doc(
        "E-cell-mark-height-picture",
        "How tall Word makes a table cell's line that holds only an inline picture 20 pt tall, "
        "with a paragraph mark of 9, 11 and 20 pt, and the same lines in the body; Liberation "
        "Sans",
        body,
        run_default_fonts=" ".join(f'w:{slot}="{CELL_FONT}"'
                                   for slot in ("ascii", "hAnsi", "eastAsia", "cs")),
        media=(("image1.png", grey_png(53, 27)),),
    )


def cell_mark_height_merged() -> Doc:
    def eight(value: str) -> str:
        return para(run(value, size=8))

    def bank_table(merged: bool) -> str:
        start = '<w:vMerge w:val="restart"/>' if merged else ""
        go_on = "<w:vMerge/>" if merged else ""
        rows = [
            row_cells(["Bank details", "Account", "Code"]),
            [cell(eight("Account holder: 8 pt text")), cell(eight("Merged account" if merged
                                                              else "Account 1"), start),
             cell(eight("Merged code" if merged else "Code 1"), start)],
            [cell(eight("Recipient's bank: 8 pt text")),
             cell(para() if merged else eight("Account 2"), go_on),
             cell(para() if merged else eight("Code 2"), go_on)],
            row_cells(["Tax number", "Value", "Value"]),
        ]
        return rule_table(rows, EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True)

    body = (
        table_case(1, "rows 2 and 3 hold 8 pt text with 9 pt paragraph marks (the "
                   "document default), their second and third cells merged vertically",
                   bank_table(True))
        + table_case(2, "the same rows without merged cells", bank_table(False))
        + para(run("End of the document."))
    )
    return Doc(
        "E-cell-mark-height-merged",
        "How tall Word makes a row of 8 pt text with a 9 pt paragraph mark beside cells merged "
        "vertically, and the same row without merged cells; Liberation Sans 9 pt by default",
        body,
        run_default_fonts=" ".join(f'w:{slot}="{CELL_FONT}"'
                                   for slot in ("ascii", "hAnsi", "eastAsia", "cs")),
        run_default_size=9,
    )


# Footnotes, the cases #482 adds after batch 10 (from the reviews of #522 and #557): the
# space after the last note, notes that cannot start on the page of their reference, notes
# longer than a page, and the text around a note that is cut. Below a reference line, 32 pt
# hold the separator and one line of a note (E-footnote-no-room); a line of the 10 pt note
# text is about 12.2 pt and the separator about 13.4 pt.
def tall_line(label: str) -> str:
    """A line 48 pt tall after a reference line, which the room left cannot hold."""
    return para(run(label), space=spacing(line=("exact", 48)))


def footnote_space_after() -> Doc:
    # 32 pt below the reference line hold the separator and the note's line but not its
    # space after.
    cases = [("a one-line note with 12 pt after, 32 pt left below the reference line", 1),
             ("the same note without space after, in a section of its own", 2)]
    body = ""
    for n, (label, note_id) in enumerate(cases, 1):
        body += (page_para(run(f"Case {n:02d}: {label}"))
                 + spacer(BODY_HEIGHT - 12 - 12 - 32)
                 + page_para(run(f"Case {n:02d}: the line that holds the reference")
                             + note_reference(note_id)))
        end = tall_line(f"Case {n:02d}: after the reference line, a line 48 pt tall")
        body += end if n == len(cases) else end.replace("</w:pPr>", f"{section()}</w:pPr>", 1)
    return Doc(
        "E-footnote-space-after",
        "A footnote of one line with 12 pt space after, from a line that leaves room below it "
        "for the separator and the note's line but not for its space after: whether the line "
        "stays on its page, and where the note ends; and the same note without space after",
        body + page_para(run("End of the document.")),
        footnotes=(note(run(" Footnote 1, one line, 12 pt after."), space=spacing(after=12)),
                   note(run(" Footnote 2, one line, no space after."))),
    )


# The cases of E-footnote-no-room-after-note: the room left below the reference line of a
# three-line note with widow control, on a page whose first line references a note of one
# line. That note and the separator take about 25.6 pt: 42 pt leave room for one line of
# the second note but not two, 30 pt for none.
AFTER_NOTE_CASES = (42, 30)


def footnote_no_room_after_note() -> Doc:
    body, footnotes = "", []
    for n, left in enumerate(AFTER_NOTE_CASES, 1):
        first, second = 2 * n - 1, 2 * n
        body += (page_para(run(f"Case {n:02d}: a one-line note from here; a 3-line note, widow "
                               f"control, {left} pt left") + note_reference(first),
                           page_break_before=n > 1)
                 + spacer(BODY_HEIGHT - 12 - 12 - left)
                 + page_para(run(f"Case {n:02d}: the line that holds the second reference")
                             + note_reference(second))
                 + tall_line(f"Case {n:02d}: after the reference line, a line 48 pt tall"))
        footnotes += [note(run(f" Footnote {first}, one line.")),
                      note(note_lines(f"Footnote {second}", 3))]
    return Doc(
        "E-footnote-no-room-after-note",
        "A three-line footnote with widow control that cannot start on the page of its "
        "reference, on a page that already holds a note of one line, with room for one line "
        "of it and for none: whether Word moves the reference line to the next page or keeps "
        "it and moves the note",
        body + page_para(run("End of the document.")),
        footnotes=tuple(footnotes),
    )


def footnote_longer_than_page() -> Doc:
    body = (page_para(run("Case 01: a footnote of 120 lines from Line 01, then 40 lines"))
            + numbered_with_refs("Line", 41, {1: note_reference(1)}))
    return Doc(
        "E-footnote-longer-than-page",
        "A footnote of 120 lines, longer than a page, from the second line of a page, with "
        "40 lines of text after it: whether a page that holds only the middle of the note "
        "takes any text, and where the text goes on",
        body + page_para(run("End of the document.")),
        footnotes=(note(note_lines("Footnote 1", 120)),),
    )


def footnote_widow_room() -> Doc:
    # 55 pt hold the separator and three lines of the note but not four; widow control
    # allows only two and two.
    body = (page_para(run("Case 01: a 4-line note, widow control, 55 pt left, then a short "
                          "line"))
            + spacer(BODY_HEIGHT - 12 - 12 - 55)
            + page_para(run("Case 01: the line that holds the reference") + note_reference(1))
            + page_para(run("Case 01: a short line"))
            + tall_line("Case 01: after the short line, a line 48 pt tall"))
    return Doc(
        "E-footnote-widow-room",
        "A four-line footnote with widow control whose reference line leaves room for the "
        "separator and three of its lines, followed by a short line: whether the short line "
        "goes into the room the cut of two and two lines leaves, or to the next page",
        body + page_para(run("End of the document.")),
        footnotes=(note(note_lines("Footnote 1", 4)),),
    )


def footnote_cut_lines(mode: int) -> Doc:
    # The paragraph's second line leaves 100 pt below it: room for its third and fourth
    # lines, the next paragraph, the separator and a few lines of the 20-line note.
    def line(value: str, refs: str = "") -> str:
        return run(value) + refs

    br = line_break_run()
    four = page_para(
        line("Case 01 paragraph, line 1") + br
        + line("Case 01 paragraph, line 2 holds a reference", note_reference(1)) + br
        + line("Case 01 paragraph, line 3 holds a reference", note_reference(2)) + br
        + line("Case 01 paragraph, line 4"),
        widow_control=False,
    )
    body = (page_para(run("Case 01: 4 lines, widow control off: line 2 has a 20-line note, "
                          "line 3 a 1-line one"))
            + spacer(BODY_HEIGHT - 12 - 24 - 100) + four
            + page_para(run("Case 01: the paragraph after it, one line")))
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-footnote-cut-lines{suffix}",
        "The lines after a line whose footnote is cut, in a paragraph of four lines without "
        "widow control: its second line references a note too long for the page, its third a "
        "note of one line, its fourth none, and a paragraph of one line follows: what stays on "
        f"the page; in compatibility mode {mode}",
        body + page_para(run("End of the document.")),
        footnotes=(note(note_lines("Footnote 1", 20)), note(run(" Footnote 2, one line."))),
        mode=mode,
    )


def footnote_rest_beside_text() -> Doc:
    # 60 pt below the reference line hold the separator and about three lines of the
    # 50-line note; its rest leaves room for about nine lines of text on the next page,
    # less than the 12 lines kept together and the 6 + 6 lines kept with the next.
    def case(n: int, label: str, text_after: str) -> str:
        return (page_para(run(f"Case {n:02d}: a 50-line note from the last line, then {label}"),
                          page_break_before=n > 1)
                + spacer(BODY_HEIGHT - 12 - 12 - 60)
                + page_para(run(f"Case {n:02d}: the line that holds the reference")
                            + note_reference(n))
                + text_after
                + page_para(run(f"Case {n:02d}: the line after")))

    kept = page_para(lines([f"Case 01 kept together, line {k}" for k in range(1, 13)]),
                     keep_lines=True)
    with_next = (page_para(lines([f"Case 02 kept with the next, line {k}"
                                  for k in range(1, 7)]), keep_next=True, keep_lines=True)
                 + page_para(lines([f"Case 02 the next paragraph, line {k}"
                                    for k in range(1, 7)]), keep_lines=True))
    body = (case(1, "12 lines kept together", kept)
            + case(2, "6 lines kept with the next 6", with_next))
    return Doc(
        "E-footnote-rest-beside-text",
        "Text beside the rest of a footnote cut from the last line of a page: a paragraph "
        "kept together, and one kept with the next, too tall for the room the rest leaves "
        "on the next page: whether Word moves them past that page or splits them on it",
        body + page_para(run("End of the document.")),
        footnotes=(note(note_lines("Footnote 1", 50)), note(note_lines("Footnote 2", 50))),
    )


# Links and bookmarks (#569, for plan PR L1 of the layout, #568): where Word puts a link's
# annotation on lines of single, 1.5 and exact 30 pt spacing, over two lines and in a table
# cell, and where a bookmark's destination is, at a paragraph's start and in mid-line. The
# links go to bookmarks of the document (w:anchor), so they need no relationships; they are
# coloured and underlined directly.
LINK_PROPS = '<w:color w:val="0563C1"/><w:u w:val="single"/>'


def link(anchor: str, value: str) -> str:
    """A link to the bookmark anchor whose text is value."""
    return (f'<w:hyperlink w:anchor="{anchor}" w:history="1">'
            f"<w:r><w:rPr>{LINK_PROPS}</w:rPr>{text(value)}</w:r></w:hyperlink>")


def bookmark(n: int, name: str, content: str = "") -> str:
    """A bookmark named name, of id n, around content (none: a bookmark of no length)."""
    return (f'<w:bookmarkStart w:id="{n}" w:name="{name}"/>{content}'
            f'<w:bookmarkEnd w:id="{n}"/>')


def link_boxes() -> Doc:
    long_text = ("a link long enough to run over two lines of the full width of the text, "
                 "from the middle of its first line into its second")
    cases = [
        ("a link in a line of single spacing", None, "Target_A"),
        ("a link in a line of 1.5 lines spacing", spacing(line=("auto", 360)), "Target_B"),
        ("a link in a line of exactly 30 pt spacing", spacing(line=("exact", 30)), "Target_C"),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: before the link, ") + link(anchor, label)
             + run(", after the link."), space=space)
        for n, (label, space, anchor) in enumerate(cases, 1)
    )
    body += para(run("Case 04: before the link, ") + link("Target_D", long_text)
                 + run(", after the link."))
    body += table_case(5, "a link in a table cell", rule_table(
        [[cell(para(run("Before the link, ") + link("Target_E", "a link in a cell")
                    + run(", after it."))), cell(para(run("The second cell.")))]],
        [TEXT_W // 2] * 2, tbl_w=(TEXT_W, "dxa"), fixed=True))
    targets = [
        para(bookmark(0, "Target_A") + run("Target A: a bookmark of no length at the start "
                                           "of this paragraph."), page_break_before=True),
        para(run("Target B: words before the bookmark, ")
             + bookmark(1, "Target_B", run("the bookmarked words"))
             + run(", words after it.")),
        para(run("Target C: words before a bookmark of no length, ") + bookmark(2, "Target_C")
             + run("and the words after it.")),
        para(bookmark(3, "Target_D", run("Target D: a bookmark around this whole "
                                          "paragraph's words"))),
        para(run("Target E: words before the bookmark, ")
             + bookmark(4, "Target_E", run("the bookmarked words")) + run(".")),
    ]
    return Doc(
        "E-link-boxes",
        "Where Word puts the annotations of links in lines of single, 1.5 lines and exactly "
        "30 pt spacing, over two lines and in a table cell, and the destinations of the "
        "bookmarks they go to, of no length at a paragraph's start and in mid-line and around "
        "words",
        body + "".join(targets) + para(run("End of the document.")),
    )


# Batch 14, part A: the hypotheses #572 leaves (#586), no-break spaces and narrowed spaces in
# justified lines (#601, #497), the settings' endnote numbering (#587), rows tied by vertically
# merged cells (#582), the pages of footnotes past the text (#604), number formats past the
# references of #498 (#546), and the height of highlights and run shading (#346).

# How far Word drops a subscript (#586 item 1): the sizes of the issue, 12, 24, 36, 48 and 72 pt
# and every point from 20 to 48, in four fonts whose descents and OS/2 subscript offsets differ.
SUBSCRIPT_DROP_SIZES = [12, *range(20, 49), 72]
SUBSCRIPT_DROP_FONTS = ("Calibri", "Liberation Sans", "Noto Sans", BARCODE_FONT)
SUBSCRIPT = '<w:vertAlign w:val="subscript"/>'


def font_props(font: str, size: float) -> str:
    """The run properties of text in font at size points."""
    f = attr(font)
    hp = half_points(size)
    return (f'<w:rFonts w:ascii="{f}" w:hAnsi="{f}" w:eastAsia="{f}" w:cs="{f}"/>'
            f'<w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/>')


def subscript_drop() -> Doc:
    # E-superscript, -sizes and -steps (Calibri and Liberation Sans, 8 to 48 pt) fit both a
    # drop by the descent and a fixed share of the size. The label is Calibri 11 pt, smaller
    # than every sample; the sample, "Base" and the subscript "123", is in the case's font and
    # size, so the line holds no other text of that font at that size. Each font starts a
    # page.
    body, n = "", 0
    for k, font in enumerate(SUBSCRIPT_DROP_FONTS):
        for size in SUBSCRIPT_DROP_SIZES:
            n += 1
            props = font_props(font, size)
            body += labelled(n, f"{font} {size} pt, subscript", styled_run("Base", props),
                             styled_run("123", props + SUBSCRIPT),
                             page_break_before=k > 0 and size == SUBSCRIPT_DROP_SIZES[0])
    return Doc(
        "E-subscript-drop",
        "The baseline shift of subscript text at 12 pt, at every point from 20 to 48 pt and "
        "at 72 pt, in Calibri, Liberation Sans, Noto Sans and Libre Barcode 128, one font "
        "after the other: whether the drop follows the font's descent, its OS/2 subscript "
        "offset or a fixed share of the size",
        body,
    )


# The last lines of a chain kept with the next that cannot move (#586 item 2). Lines of exact
# 12 pt, 58 to a page, as in E-keepnext-break; every label is the first line of its case and
# fits one line. Widow control is set on every paragraph, since the document defaults turn it
# on: off where the case repeats a known render with one thing changed, on where the label
# says so.
def kept_lines(prefix: str, count: int) -> list[str]:
    return [f"{prefix}, line {k}" for k in range(1, count + 1)]


def kept_break(n: int, after: int, widow: bool) -> str:
    """The kept paragraph of E-keepnext-break case 02: one line, a page break, and after
    lines more."""
    return page_para(run(f"Case {n:02d} kept: A") + page_break_run()
                     + lines(kept_lines(f"Case {n:02d} kept", after)),
                     keep_next=True, widow_control=widow)


def together(n: int, count: int, widow: bool, **props) -> str:
    return page_para(lines(kept_lines(f"Case {n:02d} together", count)), keep_lines=True,
                     widow_control=widow, **props)


def keepnext_last_lines() -> Doc:
    # E-keepnext-break, case 02 (widow control off): the last line of a kept paragraph that a
    # page break inside it keeps from moving goes to the page of the 3 lines kept together
    # after it. Case 01 is that case with widow control on; cases 02 and 03 a kept paragraph
    # that can move (it starts mid-page, 51 + 6 lines leave one line for the 3); case 04 one
    # that starts a page through w:pageBreakBefore (56 + 3 lines are more than 58); case 05
    # the 56 lines after the break followed by 58 kept together, a page's worth; case 06 a
    # table whose first row of 3 lines may not split after 56 lines; case 07 a chain of a
    # 10-line paragraph and 55 one-line paragraphs from the top of a page.
    off, on = {"widow_control": False}, {"widow_control": True}
    body = filler(20, "Case 01: 20 lines, then a kept paragraph with a page break and 56 lines; "
                  "widow control on", **on)
    body += kept_break(1, 56, True) + together(1, 3, True)
    for n, widow in ((2, False), (3, True)):
        state = "on" if widow else "off"
        body += filler(51, f"Case {n:02d}: 51 lines, a kept paragraph of 6 lines, 3 lines kept "
                       f"together; widow control {state}", page_break_before=True,
                       widow_control=widow)
        body += page_para(lines(kept_lines(f"Case {n:02d} kept", 6)), keep_next=True,
                          widow_control=widow)
        body += together(n, 3, widow)
    body += page_para(lines(["Case 04: kept, 56 lines from page break before; 3 lines kept "
                             "together follow; widow control off"]
                            + kept_lines("Case 04 kept", 56)[1:]),
                      keep_next=True, page_break_before=True, **off)
    body += together(4, 3, False)
    body += filler(20, "Case 05: 20 lines, a kept paragraph with a page break and 56 lines, "
                   "58 kept together; widow off", page_break_before=True, **off)
    body += kept_break(5, 56, False) + together(5, 58, False)
    body += page_para(lines(["Case 06: kept, 56 lines from page break before; then a table, "
                             "its row 1 may not split; widow off"]
                            + kept_lines("Case 06 kept", 56)[1:]),
                      keep_next=True, page_break_before=True, **off)
    rows = [([cell(page_para(lines(kept_lines("Case 06 row 1", 3)), **off)),
              cell(page_para(run("Case 06 row 1, second cell"), **off))], "<w:cantSplit/>"),
            [cell(page_para(run("Case 06 row 2"), **off)),
             cell(page_para(run("Case 06 row 2, second cell"), **off))]]
    body += rule_table(rows, HALF_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True)
    body += page_para(run("Case 06: the paragraph after the table"), **off)
    body += page_para(lines(["Case 07: from a page's top, kept 10 lines, then 55 one-line "
                             "paragraphs, 54 kept; widow off"]
                            + kept_lines("Case 07 kept", 10)[1:]),
                      keep_next=True, page_break_before=True, **off)
    body += one_liners("Case 07 chain", 54, keep_next=True, **off)
    body += page_para(run("Case 07 chain 55, not kept with the next"), **off)
    return Doc(
        "E-keepnext-last-lines",
        "The last lines of a chain kept with the next whose next paragraph does not fit below "
        "it: E-keepnext-break case 02 with widow control on, a kept paragraph of 6 lines "
        "mid-page without and with widow control, one of 56 lines from page break before, "
        "56 lines after a page break before 58 kept together, a table whose first row may "
        "not split, and a chain of a 10-line paragraph and one-line paragraphs longer than a "
        "page",
        body + page_para(run("End of the document.")),
    )


def keepnext_last_lines_section() -> Doc:
    # #586 item 2, case 7: the chain of E-keepnext-last-lines case 04 (a kept paragraph of 56
    # lines, then 3 lines kept together, no page break inside), here kept from moving by the
    # start of a section on the next page instead of page break before: once with widow
    # control off, as case 04, and once on, as case 01.
    body = page_para(run("Two cases, each a chain at the start of a section on the next page"),
                     sect=section())
    for n, widow in ((1, False), (2, True)):
        state = "on" if widow else "off"
        body += page_para(lines([f"Case {n:02d}: a section starts with a kept paragraph of 56 "
                                 f"lines; 3 lines kept together; widow {state}"]
                                + kept_lines(f"Case {n:02d} kept", 56)[1:]),
                          keep_next=True, widow_control=widow)
        body += together(n, 3, widow, sect=section() if n == 1 else None)
    return Doc(
        "E-keepnext-last-lines-section",
        "A chain kept with the next at the start of a section on the next page: a kept "
        "paragraph of 56 lines and 3 lines kept together, which do not fit a page, without "
        "and with widow control",
        body,
        last_section=section(),
    )


# Multiple line spacing at the foot of a page (#586 item 3). A single line of Calibri 11 pt is
# its OS/2 Windows ascent and descent, 1950 and 550 of 2048 units (Carlito's are the same), and
# a footnote's line of 10 pt the same share of 10 pt. The room multiple spacing adds goes below
# a line's text; the room at least spacing adds goes above it, and a line of exact height has
# its baseline at 0.8 of its height (lines.rs, from E-line-exact), with the descent below it.
CALIBRI_ASCENT, CALIBRI_DESCENT = 1950 / 2048, 550 / 2048
CALIBRI_11_LINE = (CALIBRI_ASCENT + CALIBRI_DESCENT) * 11
NOTE_LINE = (CALIBRI_ASCENT + CALIBRI_DESCENT) * 10
BODY_TEXT = (PAGE_H - 2 * MARGIN) / 20
EXACT_20 = spacing(line=("exact", 20))
# (label, w:spacing of the case's lines, the first line's height, where in the second line its
# text ends), the spacing given as (w:lineRule, w:line).
FOOT_SPACINGS = [
    ("spaced 3 lines (w:line 720)", ("auto", 720), 3 * CALIBRI_11_LINE, CALIBRI_11_LINE),
    ("spaced 1.15 lines (w:line 276)", ("auto", 276), 1.15 * CALIBRI_11_LINE, CALIBRI_11_LINE),
    ("at least 40 pt", ("atLeast", 40), 40, 40),
    ("exactly 40 pt", ("exact", 40), 40, 0.8 * 40 + CALIBRI_DESCENT * 11),
]


def exact_twips(value: int) -> str:
    """An empty paragraph exactly value twips tall, without widow control."""
    return para("", space=f'<w:spacing w:line="{value}" w:lineRule="exact"/>',
                widow_control=False)


def foot_case(n: int, spaced: tuple, side: int, where: str, note_id: int) -> tuple[str, str]:
    """A page of one case: lines of exact 20 pt from the top of the body (or of a table cell
    under a 20 pt label and the table's 0.5 pt top border, below which Word starts the cell's
    first line in E-footnote-table's render), an empty paragraph of exact
    height, a whole number of twips, that puts the end of the text of the case's second line
    side pt from the limit
    (the bottom margin, or the top of one footnote line under its separator), the case's two
    lines, and a paragraph after them; widow control off. Returns the page's paragraphs and
    the note, if any."""
    label, (rule, value), first, text_end = spaced
    off = {"widow_control": False}
    limit = BODY_TEXT - (CALIBRI_11_LINE + NOTE_LINE if where == "note" else 0)
    start = 20 + 0.5 if where == "cell" else 0
    top = limit + side - text_end - first
    count = int((top - start - 1) // 20)
    room = round((top - start - 20 * count) * 20)
    limit_name = "the footnotes" if where == "note" else "the bottom margin"
    place = " in a cell" if where == "cell" else ""
    title = (f"Case {n:02d}: {label}{place}; line 2's text ends 1 pt "
             f"{'above' if side < 0 else 'below'} {limit_name}")
    case_lines = para(lines(kept_lines(f"Case {n:02d} {label}", 2)),
                      space=spacing(line=(rule, value)), **off)
    after = page_para(run(f"Case {n:02d}: the paragraph after"), space=EXACT_20, **off)
    fill = [f"Case {n:02d} filler line {k}" for k in range(1, count + 1)]
    if where == "cell":
        content = (page_para(lines(fill), space=EXACT_20, **off) + exact_twips(room) + case_lines
                   + page_para(lines(kept_lines(f"Case {n:02d} more of the cell", 3)),
                               space=EXACT_20, **off))
        table_xml = rule_table([[cell(content), cell(page_para(run(f"Case {n:02d} second cell"),
                                                               space=EXACT_20, **off))]],
                               HALF_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True)
        page = page_para(run(title), space=EXACT_20, page_break_before=n > 1, **off) + table_xml
        return page + after, ""
    reference = note_reference(note_id) if where == "note" else ""
    first_line = page_para(run(title) + reference + line_break_run()
                           + lines(fill[1:]), space=EXACT_20, page_break_before=n > 1, **off)
    note_xml = note(run(f" Footnote {note_id}, one line.")) if where == "note" else ""
    return first_line + exact_twips(room) + case_lines + after, note_xml


def line_multiple_foot(mode: int, beneath: bool = False) -> Doc:
    # With beneath (#753, #785), the section's w:footnotePr places the footnotes beneath the
    # text (w:pos beneathText, where MS-OI29500 2.1.309 a says Word reads it); the body and
    # the notes are the same.
    # E-line-multiple (mode 15) keeps a line spaced 3 lines whose text fits, the room below
    # its text reaching 3.7 pt past the bottom margin. Here the text of the second of two
    # lines ends 1 pt above and 1 pt below the bottom margin, spaced 3 and 1.15 lines, then
    # the same above a footnote of one line and in a table cell cut across pages, and
    # lines of at least and of exactly 40 pt placed the same way: an exact 40 pt line whose
    # text ends 1 pt above the margin reaches 4.0 pt past it, an at least one does not.
    body, notes, n = "", [], 0
    for where, spacings in (("body", FOOT_SPACINGS[:2]), ("note", FOOT_SPACINGS[:2]),
                            ("cell", FOOT_SPACINGS[:2]), ("body", FOOT_SPACINGS[2:])):
        for spaced in spacings:
            for side in (-1, 1):
                n += 1
                page, note_xml = foot_case(n, spaced, side, where, len(notes) + 1)
                body += page
                if note_xml:
                    notes.append(note_xml)
    suffix = "" if mode == 15 else f"-{mode}"
    doc = Doc(
        f"E-line-multiple-foot{suffix}",
        "The last of two lines spaced 3 and 1.15 lines whose text ends 1 pt above and 1 pt "
        "below the bottom margin: whether the room the spacing adds below the text may reach "
        "past the body; the same above a footnote and in a table cell cut across pages, and "
        "lines of at least and exactly 40 pt placed so; widow control off; in compatibility "
        f"mode {mode}",
        body + page_para(run("End of the document."), widow_control=False),
        footnotes=tuple(notes),
        mode=mode,
    )
    if not beneath:
        return doc
    return dataclasses.replace(
        doc,
        name=f"E-line-multiple-foot-beneath{suffix}",
        purpose="E-line-multiple-foot with its footnotes beneath the text (w:pos beneathText "
        "in the section's w:footnotePr): whether the room that line spacing adds below a "
        "line's text moves a footnote beneath the text; body and notes unchanged; widow "
        f"control off; in compatibility mode {mode}",
        last_section=section(notes=section_notes(note_props(pos="beneathText"))),
    )


def table_header_repeat_off() -> Doc:
    # E-table-header-repeat-tall: header rows kept whole that take more than a page are left
    # off the table's last pages, and the paragraph after the table goes to a new page. Case
    # 01 is E-table-header-repeat-single-tall (a header row of 60 lines, which Word cuts over
    # two pages) with 50 body rows, which go on to a page after the header row's last; case 02
    # header rows that fit a page with room for one short row below them, and a body row of
    # 10 lines that may not split, which does not fit under them on the next page either;
    # cases 03 to 05 the table of -tall with 30 body rows, followed at once by a second
    # table, by an empty paragraph ending the section before a continuous one, and by a
    # paragraph with 24 pt before.
    header = "<w:tblHeader/>"

    def head(n: int, r: int, count: int) -> tuple:
        return ([cell(numbered_lines(f"Case {n:02d} head {r}", count)),
                 cell(para(run(f"Case {n:02d} head {r}b"))),
                 cell(para(run(f"Case {n:02d} head {r}c")))], header)

    def rows(n: int, count: int) -> list:
        return [row_cells([f"Case {n:02d} body {r:02d}a", f"body {r:02d}b", f"body {r:02d}c"])
                for r in range(1, count + 1)]

    def table_of(rows_xml: list) -> str:
        return rule_table(rows_xml, EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True,
                          border_eighths=48)

    def label(n: int, value: str) -> str:
        return para(run(f"Case {n:02d}: {value}"), page_break_before=n > 1)

    tall = "2 header rows of 35 lines, 30 body rows, then"
    body = (label(1, "row 1 is a header row of 60 lines; 50 body rows follow, then a paragraph")
            + table_of([head(1, 1, 60)] + rows(1, 50))
            + para(run("Case 01: the paragraph after the table")))
    tall_row = ([cell(numbered_lines("Case 02 tall row", 10)), cell(para(run("tall row b"))),
                 cell(para(run("tall row c")))], "<w:cantSplit/>")
    body += (label(2, "header rows 1 and 2 of 22 lines each, a body row of 1 line, one of 10 "
                   "that may not split")
             + table_of([head(2, 1, 22), head(2, 2, 22)] + rows(2, 1) + [tall_row])
             + para(run("Case 02: the paragraph after the table")))
    second = rule_table([row_cells([f"Case 03 second table, row {r}", f"row {r}b"])
                         for r in range(1, 4)], HALF_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True)
    body += (label(3, f"{tall} at once a second table of 2 columns")
             + table_of([head(3, 1, 35), head(3, 2, 35)] + rows(3, 30)) + second
             + para(run("Case 03: the paragraph after the second table")))
    body += (label(4, f"{tall} a continuous section break")
             + table_of([head(4, 1, 35), head(4, 2, 35)] + rows(4, 30))
             + para(sect=section())
             + para(run("Case 04: the first paragraph of the continuous section")))
    body += (label(5, f"{tall} a paragraph with 24 pt before")
             + table_of([head(5, 1, 35), head(5, 2, 35)] + rows(5, 30))
             + para(run("Case 05: the paragraph after the table, 24 pt before"),
                    space=spacing(before=24)))
    return Doc(
        "E-table-header-repeat-off",
        "Tables that go on without their header rows (w:tblHeader): a header row of 60 lines "
        "with 50 body rows, then a paragraph; header rows just under a page and a body row "
        "that may not split, with the table ending on the next page; and two header rows of "
        "35 lines followed by a second table, by a continuous section break and by a "
        "paragraph with space before",
        body + para(run("End of the document.")),
        last_section=section(kind="continuous"),
    )


# No-break spaces in justified lines (#601). Each case's first line holds 14 words of
# Liberation Sans 11 pt, about 30 pt narrower than the text, before "information", which does
# not fit even with the spaces narrowed by a fifth; "~" stands for the case's space and "-" for
# a w:noBreakHyphen. The lines were set by their advances in Liberation Sans, which the test
# measures.
JUSTIFY_FONT = "Liberation Sans"
NBSP_SPACES = ("\u00a0", "\u202f", "\u2007")
NBSP_LINES = {
    "\u00a0": (
        "during order there state each~already follow group before point word heard since about",
        "place earth been because~~~since know home most even-~move times same state have",
        "each~three~much~bring~many~above~house~paper~where~better~earth~years~family~home",
    ),
    "\u202f": (
        "years water round whole thing~since come earth though bring which found house study",
        "world never need carry~~~open young house found name-~group came which great other",
        "when~often~leave~before~times~heard~bring~during~while~because~home~house~stand~each",
    ),
    "\u2007": (
        "being made show follow found~good heard great years seem were answer stand three",
        "many came need what~~~often paper letter study again-~could round found some well",
        "two~both~carry~their~place~times~room~bring~home~leave~short~water~know~large",
    ),
}
NBSP_NAMES = {"\u00a0": "no-break space U+00A0", "\u202f": "narrow no-break space U+202F",
              "\u2007": "figure space U+2007"}


def justified_runs(value: str, props: str) -> str:
    """One run of value, with a w:noBreakHyphen at every U+2011 in it."""
    inner = "<w:noBreakHyphen/>".join(text(piece) for piece in value.split("\u2011"))
    return f"<w:r><w:rPr>{props}</w:rPr>{inner}</w:r>"


def justify_nbsp(mode: int) -> Doc:
    props = font_props(JUSTIFY_FONT, 11)
    body, n = "", 0
    for space in NBSP_SPACES:
        name = NBSP_NAMES[space]
        for shape, template in enumerate(NBSP_LINES[space]):
            n += 1
            words = template.replace("-", " ").replace("~", " ").split()
            if shape == 0:
                at = template.split("~")[0].split()[-1]
                what = f"one {name} after \"{at}\""
            elif shape == 1:
                at = template.split("~")[0].split()[-1]
                what = f"three {name} after \"{at}\", one after a non-breaking hyphen"
            else:
                what = f"only {name} between the {len(words)} words of line 1"
            line = template.replace("-", "\u2011").replace("~", space)
            body += para(run(f"Case {n:02d}: {what}"), space=spacing(before=6))
            body += para(justified_runs(line + " information ends the case.", props), jc="both")
    return Doc(
        f"E-justify-nbsp-{mode}",
        "Justified lines of Liberation Sans 11 pt that need their gaps widened, holding a "
        "no-break space (U+00A0) between two words, three in a row and one after a "
        "non-breaking hyphen (w:noBreakHyphen), and only no-break spaces; the same with the "
        "narrow no-break space U+202F and the figure space U+2007: whether they widen as the "
        f"spaces do; in compatibility mode {mode}",
        body,
        mode=mode,
    )


# The endnote numbering of the settings (#587): Word ignores the settings' w:footnotePr
# (E-footnote-numbering-settings); whether it takes their w:endnotePr where a section has none.
def endnote_numbering_settings() -> Doc:
    def refs(first: int) -> list[str]:
        return [run(f"Line {k} holds a reference") + note_reference(first + k - 1, "endnote")
                for k in (1, 2)]

    pages = [
        ([[run("Section 1: no w:endnotePr in the section")] + refs(1)], section()),
        ([[run("Section 2: lowerLetter in the section's w:endnotePr")] + refs(3)],
         section(notes=section_notes(endnotes=note_props(fmt="lowerLetter")))),
    ]
    return Doc(
        "E-endnote-numbering-settings",
        "Endnote numbers set by the document-wide w:endnotePr of the settings (upper Roman "
        "from 3, restarting in each section, at the end of the document): in a section "
        "without w:endnotePr and in one whose w:endnotePr gives lower-case letters only, two "
        "references each",
        note_pages(pages),
        endnotes=tuple(note(run(f" Endnote {k}, one line."), kind="endnote") for k in range(1, 5)),
        endnote_props=note_props(pos="docEnd", fmt="upperRoman", start=3, restart="eachSect"),
        last_section=pages[-1][1],
    )


# Rows tied by vertically merged cells (#582). Three columns of Liberation Sans 11 pt text with
# all borders; a merge's text is one paragraph of the lines its label names.
RESTART = '<w:vMerge w:val="restart"/>'
GO_ON = "<w:vMerge/>"


def merge_text(value: str, count: int, **props) -> str:
    return para(lines([f"{value}, line {k}" for k in range(1, count + 1)]), **props)


def merged_only_row(n: int, merge: int, own: int, *, margins: bool = False,
                    before: bool = False, height: str = "") -> str:
    """Row 2 holds only merged cells: the rest of a merge from row 1, a merge of merge lines
    starting (with top and bottom cell margins of 4 pt, or 6 pt space before its text) and
    one of one line starting; row 3 has a cell of own lines and the two merges' rest; height
    is row 2's w:trHeight."""
    tc_mar = ('<w:tcMar><w:top w:w="80" w:type="dxa"/><w:bottom w:w="80" w:type="dxa"/>'
              "</w:tcMar>") if margins else ""
    space = {"space": spacing(before=6)} if before else {}
    rows = [
        [cell(para(run(f"Case {n:02d} merge from row 1")), RESTART),
         cell(para(run("Row 1 b"))), cell(para(run("Row 1 c")))],
        ([cell(para(), GO_ON),
          cell(merge_text(f"Case {n:02d} merge from row 2", merge, **space), RESTART + tc_mar),
          cell(para(run("Merge from row 2")), RESTART)], height),
        [cell(merge_text("Row 3 own", own)), cell(para(), GO_ON), cell(para(), GO_ON)],
        row_cells(["Row 4 a", "Row 4 b", "Row 4 c"]),
    ]
    return rule_table(rows, EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True)


def tall_merge(n: int, height: str = "") -> str:
    """A merge of 5 lines over rows 2 and 3, which have cells of one line of their own;
    height is the w:trHeight of rows 2 and 3."""
    rows = [
        row_cells(["Row 1 a", "Row 1 b", "Row 1 c"]),
        ([cell(merge_text(f"Case {n:02d} merge", 5), RESTART), cell(para(run("Row 2 own b"))),
          cell(para(run("Row 2 own c")))], height),
        ([cell(para(), GO_ON), cell(para(run("Row 3 own b"))), cell(para(run("Row 3 own c")))],
         height),
        row_cells(["Row 4 a", "Row 4 b", "Row 4 c"]),
    ]
    return rule_table(rows, EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True)


def continuations_only(n: int, first: int) -> str:
    """Row 1 starts three merges, the first of first lines; row 2 holds only their rest."""
    rows = [
        [cell(merge_text(f"Case {n:02d} merge a", first), RESTART),
         cell(para(run("Merge b")), RESTART), cell(para(run("Merge c")), RESTART)],
        [cell(para(), GO_ON), cell(para(), GO_ON), cell(para(), GO_ON)],
        row_cells(["Row 3 a", "Row 3 b", "Row 3 c"]),
    ]
    return rule_table(rows, EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True)


def table_vmerge_heights(mode: int) -> Doc:
    # generated/invoice-ru: a row holding the rest of a one-line merge and the start of a
    # merge of one line is a line of that text high, and the row after it as tall as its own
    # text. #578 gives such a row the first line of the merges that start in it, with their
    # cell margins, and lets a merge taller than its rows make the last of them taller.
    at_least = '<w:trHeight w:val="400" w:hRule="atLeast"/>'
    exact = '<w:trHeight w:val="400" w:hRule="exact"/>'
    cases = [(f"row 2 holds only merged cells, its merge {merge} line{'s' * (merge > 1)}; "
              f"row 3's own cell {own} line{'s' * (own > 1)}",
              lambda n, m=merge, o=own: merged_only_row(n, m, o))
             for own in (1, 3) for merge in (1, 2, 3)]
    cases += [
        ("as case 02, the merge's cell with 4 pt top and bottom margins (w:tcMar)",
         lambda n: merged_only_row(n, 2, 1, margins=True)),
        ("as case 02, the merge's text with 6 pt space before",
         lambda n: merged_only_row(n, 2, 1, before=True)),
        ("a merge of 5 lines over rows 2 and 3, which have cells of 1 line of their own",
         tall_merge),
        ("row 2 holds only the rest of three merges of 1 line from row 1",
         lambda n: continuations_only(n, 1)),
        ("row 2 holds only the rest of three merges from row 1, the first of 3 lines",
         lambda n: continuations_only(n, 3)),
        ("as case 03, row 2 at least 20 pt (w:trHeight)",
         lambda n: merged_only_row(n, 3, 1, height=at_least)),
        ("as case 03, row 2 exactly 20 pt (w:trHeight)",
         lambda n: merged_only_row(n, 3, 1, height=exact)),
        ("as case 09, rows 2 and 3 at least 20 pt (w:trHeight)",
         lambda n: tall_merge(n, at_least)),
        ("as case 09, rows 2 and 3 exactly 20 pt (w:trHeight)",
         lambda n: tall_merge(n, exact)),
    ]
    body = ""
    for n, (label, make) in enumerate(cases, 1):
        # Cases 07 and 12 start a page, so that no table is cut over pages.
        body += para(run(f"Case {n:02d}: {label}"), page_break_before=n in (7, 12),
                     space=spacing(before=12)) + make(n)
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-table-vmerge-heights{suffix}",
        "The heights of table rows tied by vertically merged cells (w:vMerge): a row of only "
        "merged cells starting a merge of 1, 2 and 3 lines, with the next row's own cell of 1 "
        "and 3 lines; that merge with cell margins and with space before; a merge of 5 lines "
        "over two rows of one line; a row of only continuations; and rows of at least and "
        f"exact height; Liberation Sans; in compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
        run_default_fonts=" ".join(f'w:{slot}="{CELL_FONT}"'
                                   for slot in ("ascii", "hAnsi", "eastAsia", "cs")),
    )


# Narrowed spaces in justified lines (#497, #606). Each case's first line is a line of words of
# Liberation Sans 11 pt and the word after it, which fits on the line only if the line's spaces,
# the one before that word included, narrow by the share the label names; the label also says
# how much of the word reaches past the margin at the spaces' natural width, as a share of its
# own width. Cases 01 to 05 need 5 to 30 % with a long word; cases 06 to 14 about 10 and about
# 20 % with words of different widths; cases 15 to 21 the same share of a word, with 5 to 25
# spaces. The words were set by their advances in Liberation Sans, which the test measures;
# its advances fall near steps of 0.61 pt, so the shares are near, not at, round numbers.
NARROW_CASES = [
    # (the first line's words, the next word, its share of the spaces, its share past the end)
    ("more shall clear paper round carry follow found them learn other went differ came",
     "information", 5.5, 4.3),
    ("great know word letter went what think could leave because here must place plain",
     "information", 9.9, 7.8),
    ("home here even which under years much young each stand make might line about",
     "information", 19.9, 15.7),
    ("open been family often before sound page letter point seem learn while heard differ",
     "information", 25.7, 20.2),
    ("study bring hand about page being short came name never even sound each would",
     "information", 30.0, 23.6),
    ("think mother together room never before while which follow every where plain again "
     "white", "two", 9.8, 24.6),
    ("thing home early close page stand went must there place administrations much read "
     "along", "be", 9.9, 34.6),
    ("came here great have order home good administrations earth point learn write again "
     "began", "at", 9.9, 46.4),
    ("while responsibilities story here even there name open carry think state study should "
     "began", "is", 9.9, 53.2),
    ("show short family thing spell room today have what keep already most understandings "
     "want", "a", 9.9, 69.0),
    ("water round simple them below make world show above must same where people after",
     "should", 19.8, 26.2),
    ("open learn them were clear have many come near administrations here order even house",
     "time", 19.9, 40.9),
    ("because during hand began count thing round above would when work every leave mother",
     "the", 20.0, 56.0),
    ("name together sound second clear without under differ what figure never years where "
     "room", "on", 19.9, 69.6),
    ("you point and went call the left side later she kind line said next best this we that "
     "who boy", "time", 9.9, 29.2),
    ("above change together should already could mother during electroencephalograph paper",
     "time", 20.0, 29.4),
    ("through misinterpretations because together uncharacteristically house "
     "interdepartmental", "time", 28.3, 29.2),
    ("institutionalisation internationalisation leave electroencephalograph "
     "compartmentalisation", "time", 39.8, 29.3),
    ("he of my in is its start way go next day you will put up no by right be now part to "
     "year for as", "the", 10.3, 51.5),
    ("might without short which plain much compartmentalisation should need home whole there",
     "the", 21.5, 51.6),
    ("straightforwardness question because responsibilities enough experimentation page "
     "group", "the", 30.0, 47.9),
]


def justify_narrow(mode: int) -> Doc:
    props = font_props(JUSTIFY_FONT, 11)
    body = ""
    for n, (words, word, share, past) in enumerate(NARROW_CASES, 1):
        count = len(words.split())
        body += para(run(f"Case {n:02d}: {count} spaces narrowed {share:.1f} % hold \"{word}\", "
                         f"{past:.1f} % of it past the margin"), space=spacing(before=6))
        body += para(styled_run(f"{words} {word} and the second line ends the case.", props),
                     jc="both")
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-justify-narrow{suffix}",
        "Justified lines of Liberation Sans 11 pt whose next word fits only if their spaces "
        "narrow by about 5, 10, 20, 25 and 30 %; at about 10 and 20 %, next words of different "
        "widths, so that from a quarter to seven tenths of the word reaches past the margin; "
        "and the same word as far past the margin with 5 to 25 spaces: how far Word narrows "
        f"the spaces to keep the word; in compatibility mode {mode}",
        body,
        mode=mode,
    )


# The pages of footnotes past the last page of text (#604): section 1 has one line; section 2,
# continuous and with a title page, has one line that references a note of 12 lines of exact
# 120 pt. Page 1 has room for five of them below the two lines and the separator, each later
# page for five below the continuation separator, so the note runs onto two more pages.
def footnote_pages_section() -> Doc:
    def header(name: str, label: str) -> tuple[str, str]:
        return header_part(name, page_para(run(label)))

    first = (("headerReference", "default", "header1.xml"),
             ("footerReference", "default", "footer1.xml"))
    second = (("headerReference", "default", "header2.xml"),
              ("headerReference", "first", "header3.xml"),
              ("footerReference", "default", "footer2.xml"),
              ("footerReference", "first", "footer3.xml"))
    body = (para(run("Section 1: one line"), sect=section(refs=first))
            + para(run("Section 2: continuous, a title page; this line references a note of 12 "
                       "lines of 120 pt") + note_reference(1)))
    return Doc(
        "E-footnote-pages-section",
        "A footnote of 12 lines of exact 120 pt that runs two pages past the last line of "
        "text, referenced from a continuous section with a title page after a section of one "
        "line: which section's headers and footers the note's pages take, and how they count "
        "in SECTIONPAGES",
        body,
        headers=(header("header1.xml", "Header of section 1, default"),
                 counting_footer("footer1.xml", "Footer of section 1, default: page"),
                 header("header2.xml", "Header of section 2, default"),
                 header("header3.xml", "Header of section 2, first page"),
                 counting_footer("footer2.xml", "Footer of section 2, default: page"),
                 counting_footer("footer3.xml", "Footer of section 2, first page: page")),
        footnotes=(note(note_lines("Footnote 1", 12), space=spacing(line=("exact", 120))),),
        last_section=section(kind="continuous", refs=second, title_page=True),
    )


# Number formats past what E-number-formats and E-number-formats-letters show (#546). Each case
# is a section of one page whose numbers start where its label says; PAGE fields show the
# number in the formats the label names, with \* Arabic beside them.
def number_cases(cases: list[tuple[int, str | None, list[str]]], first: int = 1,
                 detail: Callable[[int], str] | None = None,
                 size: tuple[int, int] = (PAGE_W, PAGE_H)) -> list:
    """Sections for (page start, page number format, \\* switches of PAGE); detail gives
    the text that follows a case's label for its start; size, the page's, in twips."""
    sections = []
    for n, (start, page_format, switches) in enumerate(cases, first):
        what = "Chicago page numbers" if page_format else "page numbers"
        more = detail(start) if detail else ""
        contents = [run(f"Case {n:02d}: {what} restarted at {start}{more}")]
        for switch in switches:
            instr = f"PAGE \\* {switch}" if switch else "PAGE"
            contents.append(run(f"{instr}: ") + field(instr))
        sections.append((contents, section(page_start=start, page_format=page_format,
                                           size=size)))
    return sections


def number_formats_limits() -> Doc:
    words = ["CardText", "OrdText", "DollarText", "Arabic"]
    cases = [(999999, None, words), (1000000, None, words)]
    cases += [(start, None, ["Hex", "Arabic"]) for start in (32767, 32768, 65536)]
    cases += [(start, "chicago", ["", "Arabic"]) for start in (118, 120, 121, 200, 256, 257, 1000)]
    cases += [(start, None, ["ROMAN", "Arabic"]) for start in (64999, 65000, 100000)]
    cases += [(27, None, ["CardText \\* Caps", "OrdText \\* Upper", "Arabic"])]
    sections = number_cases(cases)
    return Doc(
        "E-number-formats-limits",
        "PAGE fields past the limits of the references: numbers in words (CardText, OrdText, "
        "DollarText) at 999999 and 1000000, Hex at 32767, 32768 and 65536, Chicago page "
        "numbers restarted at 118, 120, 121, 200, 256, 257 and 1000, ROMAN at 64999, 65000 and "
        "100000, and CardText with \\* Caps and OrdText with \\* Upper at 27",
        sectioned(sections),
        last_section=sections[-1][1],
    )


# Where Word's Roman numerals end (#546): E-number-formats-letters shows 10000 as ten M, and
# E-number-formats-limits shows the error text for 64999, so the first number Word cannot
# write lies between 10001 and 64999. The cases bisect that range: round thousands, whose
# numerals are M alone; the powers of two 16384 and 32768 and the numbers below them; and
# 16383, 31888 and 63888, whose numerals are longer than those of larger round thousands
# (20000 and 24000, 32000 to 40000, 64000), so that a limit on the numeral's length and one
# on the number differ. The pages are A3 in landscape, whose text column, 1046.6 pt wide,
# holds the longest line, the 75 letters of 63888 in ROMAN, unbroken.
ROMAN_STARTS = [10001, 12000, 16000, 16383, 16384, 20000, 24000, 28000, 31888, 32000, 32767,
                32768, 36000, 40000, 48000, 56000, 63888, 64000]


def roman(number: int) -> str:
    """number as Word's Roman numeral: one M for every thousand, then the hundreds, tens and
    units."""
    digits = (("C", "D", "M"), ("X", "L", "C"), ("I", "V", "X"))
    out = "M" * (number // 1000)
    for k, (one, five, ten) in enumerate(digits):
        digit = number // 10 ** (2 - k) % 10
        out += {0: "", 4: one + five, 9: one + ten}.get(
            digit, (five if digit >= 5 else "") + one * (digit % 5))
    return out


def number_formats_roman() -> Doc:
    def detail(start: int) -> str:
        return f", a numeral of {len(roman(start))} letters"

    sections = number_cases([(start, None, ["ROMAN", "roman", "Arabic"])
                             for start in ROMAN_STARTS], detail=detail, size=(A3[1], A3[0]))
    return Doc(
        "E-number-formats-roman",
        "Up to which number Word writes Roman numerals: PAGE fields in ROMAN, roman and "
        "Arabic at page numbers from 10001 to 64000, between the 10000 Word writes and the "
        "64999 it does not; round thousands, the powers of two 16384 and 32768 and the "
        "numbers below them, and 16383, 31888 and 63888, whose numerals are longer than "
        "those of 20000 and 24000, of 32000 to 40000 and of 64000; each label gives the "
        "numeral's length; A3 pages in landscape, whose text column holds every numeral on "
        "its line unbroken",
        sectioned(sections),
        last_section=sections[-1][1],
    )


GERMAN_STARTS = [0, 1, 3, 7, 8, 16, 17, 21, 100, 101, 1000, 1001, 1665, 999999]
LANGUAGES = (("French", "fr-FR"), ("Spanish", "es-ES"), ("Russian", "ru-RU"))


def number_formats_languages() -> Doc:
    def in_language(switch: str, name: str, lang: str) -> str:
        return (run(f"PAGE \\* {switch} in {name}: ")
                + complex_field(f"PAGE \\* {switch}", "1", f'<w:lang w:val="{lang}"/>'))

    sections = []
    for n, start in enumerate(GERMAN_STARTS, 1):
        contents = [run(f"Case {n:02d}: page numbers restarted at {start}")]
        contents += [in_language(s, "German", "de-DE") for s in ("CardText", "OrdText", "Ordinal")]
        contents += [run("PAGE \\* Arabic: ") + field("PAGE \\* Arabic")]
        sections.append((contents, section(page_start=start)))
    n = len(GERMAN_STARTS) + 1
    contents = [run(f"Case {n:02d}: page numbers restarted at 27"),
                in_language("DollarText", "German", "de-DE")]
    contents += [in_language(s, name, lang) for name, lang in LANGUAGES
                 for s in ("CardText", "Ordinal")]
    sections.append((contents, section(page_start=27)))
    return Doc(
        "E-number-formats-languages",
        "PAGE fields in words and ordinals in German (CardText, OrdText, Ordinal) at 0, 1, 3, "
        "7, 8, 16, 17, 21, 100, 101, 1000, 1001, 1665 and 999999, and DollarText in German, "
        "and CardText and Ordinal in French, Spanish and Russian at 27, each field's runs in "
        "the language",
        sectioned(sections),
        last_section=sections[-1][1],
    )


# List labels and note numbers in the formats whose fields E-number-formats shows (#546, case 7
# and the comments of 2026-11-09 and 2026-11-10): lists from w:start 0, 781 and 116, labels in
# words and ordinals from 27 in a German paragraph, and footnotes numbered by their sections
# from 781, 0, 116 and 27.
def start_level(start: int, fmt: str) -> str:
    return level(0, fmt, "%1.", left=720, hanging=720, suffix="space").replace(
        '<w:start w:val="1"/>', f'<w:start w:val="{start}"/>', 1)


LABEL_LISTS = [
    # (format, w:start, items, the languages of the paragraph's runs and of its mark)
    ("lowerLetter", 0, 3, None, None), ("lowerLetter", 781, 3, None, None),
    ("upperRoman", 0, 3, None, None), ("upperRoman", 781, 3, None, None),
    ("cardinalText", 0, 3, None, None), ("cardinalText", 781, 3, None, None),
    ("chicago", 116, 3, None, None),
    ("ordinal", 27, 2, "de-DE", "de-DE"), ("ordinal", 27, 2, "de-DE", "en-US"),
    ("cardinalText", 27, 2, "de-DE", "de-DE"), ("cardinalText", 27, 2, "de-DE", "en-US"),
    ("ordinalText", 27, 2, "de-DE", "de-DE"), ("ordinalText", 27, 2, "de-DE", "en-US"),
]
NOTE_NUMBERINGS = [
    # (format, w:numStart, references, the language of the references)
    ("lowerLetter", 781, 3, None), ("lowerLetter", 0, 2, None), ("upperRoman", 0, 2, None),
    ("chicago", 116, 3, None), ("cardinalText", 27, 2, "de-DE"),
]


def number_formats_labels() -> Doc:
    numbering, body = [], ""
    for n, (fmt, start, items, lang, mark) in enumerate(LABEL_LISTS, 1):
        numbering.append(abstract_num(n, f"{0x14A00000 + n:08X}", [start_level(start, fmt)]))
        where = f", its runs in {lang} and its mark in {mark}" if lang else ""
        body += para(run(f"Case {n:02d}: a list in {fmt} from w:start {start}, {items} items"
                         f"{where}"), space=spacing(before=6))
        props = f'<w:lang w:val="{lang}"/>' if lang else ""
        for k in range(1, items + 1):
            body += para(styled_run(f"Case {n:02d} item {k}", props), list_item=(n, 0),
                         mark=f'<w:lang w:val="{mark}"/>' if mark else None)
    numbering += [num(n, n) for n in range(1, len(LABEL_LISTS) + 1)]
    pages, first = [], 1
    for n, (fmt, start, count, lang) in enumerate(NOTE_NUMBERINGS, len(LABEL_LISTS) + 1):
        style = reference_style("footnote")
        if lang:
            style = style.replace("</w:rPr>", f'<w:lang w:val="{lang}"/></w:rPr>')
        where = f", the references in {lang}" if lang else ""
        contents = [run(f"Case {n:02d}: footnotes in {fmt} from w:numStart {start}{where}")]
        contents += [run(f"Line {k} holds a reference")
                     + f'<w:r>{style}<w:footnoteReference w:id="{first + k - 1}"/></w:r>'
                     for k in range(1, count + 1)]
        first += count
        pages.append(([contents], section(notes=section_notes(note_props(
            fmt=fmt, start=start, restart="eachSect")))))
    return Doc(
        "E-number-formats-labels",
        "List labels in lowerLetter, upperRoman and cardinalText from w:start 0 and 781 and in "
        "chicago from 116, labels in ordinal, cardinalText and ordinalText from 27 in a German "
        "paragraph whose mark is German or English, and footnotes numbered in lowerLetter "
        "from 781 and 0, in upperRoman from 0, in chicago from 116 and in cardinalText from 27 "
        "with German references",
        body + note_pages([([[run("End of the lists")]], section())] + pages),
        numbering="".join(numbering),
        footnotes=tuple(note(run(f" Footnote {k}, one line.")) for k in range(1, first)),
        last_section=pages[-1][1],
    )


# The height of highlights and run shading (#346): every case once with a yellow highlight and
# once with run shading D9D9D9; Calibri 11 pt unless the label names a font.
HIGHLIGHT_YELLOW = '<w:highlight w:val="yellow"/>'
MARKS = (("highlight yellow", HIGHLIGHT_YELLOW), ("run shading D9D9D9", RUN_SHADING))
RAISED_6 = '<w:position w:val="12"/>'


def marked_lines(mark: str, count: int = 2) -> str:
    inner = "<w:br/>".join(text(f"marked text, line {k}") for k in range(1, count + 1))
    return f"<w:r><w:rPr>{mark}</w:rPr>{inner}</w:r>"


def highlight_spacing() -> Doc:
    size_6 = '<w:sz w:val="12"/><w:szCs w:val="12"/>'
    size_20 = '<w:sz w:val="40"/><w:szCs w:val="40"/>'
    cases = [
        ("two lines spaced 1.15 lines", lambda m: [marked_lines(m)],
         {"space": spacing(line=("auto", 276))}),
        ("two lines spaced 1.5 lines", lambda m: [marked_lines(m)],
         {"space": spacing(line=("auto", 360))}),
        ("two lines spaced 2 lines", lambda m: [marked_lines(m)],
         {"space": spacing(line=("auto", 480))}),
        ("at least 24 pt spacing", lambda m: [styled_run("marked text", m)],
         {"space": spacing(line=("atLeast", 24))}),
        ("a 6 pt run between plain 11 pt runs",
         lambda m: [styled_run("plain ", ""), styled_run("marked 6 pt", size_6 + m),
                    styled_run(" plain", "")], {}),
        ("an 11 pt run beside a plain 20 pt run",
         lambda m: [styled_run("marked text", m), styled_run(" PLAIN 20", size_20)], {}),
        ("an 11 pt run, the paragraph mark 20 pt", lambda m: [styled_run("marked text", m)],
         {"mark": size_20}),
        *((f"{font} 12 pt", lambda m, f=font: [styled_run("marked text", font_props(f, 12) + m)],
           {}) for font in ("Times New Roman", "Arial", "Cambria")),
        ("lowered 6 pt (w:position -12)",
         lambda m: [styled_run("base ", ""),
                    styled_run("lowered", '<w:position w:val="-12"/>' + m)], {}),
        ("beside a plain run raised 6 pt (w:position 12)",
         lambda m: [styled_run("marked", m), styled_run(" raised", RAISED_6)], {}),
        ("a tab raised 6 pt (w:position 12)",
         lambda m: [styled_run("before", m), tab_run(RAISED_6 + m), styled_run("after", m)], {}),
    ]
    body, n = "", 0
    for label, samples, props in cases:
        for kind, mark in MARKS:
            n += 1
            body += labelled(n, f"{kind}, {label}", *samples(mark), **props)
    return Doc(
        "E-highlight-spacing",
        "The box of a yellow highlight and of run shading D9D9D9 on two lines spaced 1.15, "
        "1.5 and 2 lines, at least 24 pt, a 6 pt run between 11 pt runs, an 11 pt run beside "
        "a 20 pt run and with a 20 pt paragraph mark, Times New Roman, Arial and Cambria at "
        "12 pt, text lowered 6 pt, text beside a raised run, and a raised tab",
        body,
    )


# Batch 14, part B: floating and VML objects (#314, #400, #521, #548, #592). Pictures in
# headers, footers and notes have image relationships of their own part (part_rels()).

# The picture of the anchor documents: a grey PNG of 128 x 64 px, drawn 96 x 48 pt (about
# the 100 x 50 pt #314 asks for), or 48 x 24 pt where it has to fit a margin of 72 pt.
ANCHOR_PICTURE = ("image1.png", grey_png(128, 64))
ANCHOR_SIZE = (96, 48)
MARGIN_SIZE = (48, 24)
# A4 with margins of 72 pt on the left and at the top and of 144 pt on the right and at the
# bottom: a text column of 379.3 pt and a body of 625.9 pt. The centre of the margins (a
# picture of 96 x 48 pt from x 213.65 and y 360.95) is not the page's (249.65 and 396.95),
# and the right and bottom margin areas are twice as wide as the left and top ones.
WIDE_MARGIN = 2880


def wide_margins(**options) -> str:
    """section() with the margins of 72 pt on the left and at the top and 144 pt on the right
    and at the bottom."""
    return section(margins=(MARGIN, WIDE_MARGIN), sides=(MARGIN, WIDE_MARGIN), **options)


def floating_picture(n: int, size: tuple[float, float], across: tuple[str, float | str],
                     down: tuple[str, float | str], name: str = "image1.png",
                     **options) -> str:
    """A run holding a floating DrawingML picture of the media part name, in front of the
    text and not wrapped unless options say otherwise (anchored_drawing())."""
    return picture_run(anchored_drawing(n, *size, drawing_picture(name, *size),
                                        across=across, down=down, **options))


def paged_cases(cases: list[tuple[str, str]], first: int = 1, sect: str | None = None,
                new_page: bool = False) -> str:
    """One case to a page, numbered from first: an empty line of exact 100 pt, so that no
    picture aligned to the top of the margin covers the label, then the label's paragraph,
    which holds the case's floating objects; sect, the properties of a section that ends with
    the last case; new_page starts the first case on a new page too."""
    return "".join(
        para("", space=spacing(line=("exact", 100)), page_break_before=new_page or k > 0)
        + para(objects + run(f"Case {n:02d}: {label}"),
               sect=sect if k == len(cases) - 1 else None)
        for k, (n, (label, objects)) in enumerate(enumerate(cases, first)))


def anchor_page() -> Doc:
    def picture(n: int, across: float | str, down: float | str) -> str:
        return floating_picture(n, ANCHOR_SIZE, ("page", across), ("page", down))

    cases = [
        ("300 pt from the page's left edge and 400 pt below its top", picture(1, 300, 400)),
        ("aligned left and top against the page", picture(2, "left", "top")),
        ("centred across and down the page", picture(3, "center", "center")),
        ("aligned right and bottom against the page", picture(4, "right", "bottom")),
    ]
    return Doc(
        "E-anchor-page",
        "Where Word puts a floating picture of 96 x 48 pt placed from the page (relativeFrom "
        "page across and down): 300 pt across and 400 pt down, aligned left and top, centred, "
        "and aligned right and bottom; one picture to a page, the margins 72 pt on the left "
        "and top and 144 pt on the right and bottom, no wrapping",
        paged_cases(cases) + para(run("End of the document.")),
        media=(ANCHOR_PICTURE,),
        last_section=wide_margins(),
    )


def anchor_margin() -> Doc:
    picture = floating_picture
    cases = [
        ("96 x 48 pt, 200 pt across and 300 pt down from the margins",
         picture(1, ANCHOR_SIZE, ("margin", 200), ("margin", 300))),
        ("96 x 48 pt, aligned left and top against the margins",
         picture(2, ANCHOR_SIZE, ("margin", "left"), ("margin", "top"))),
        ("96 x 48 pt, centred across and down the margins",
         picture(3, ANCHOR_SIZE, ("margin", "center"), ("margin", "center"))),
        ("96 x 48 pt, aligned right and bottom against the margins",
         picture(4, ANCHOR_SIZE, ("margin", "right"), ("margin", "bottom"))),
    ]
    for start, (across, down) in ((5, ("leftMargin", "topMargin")),
                                  (9, ("rightMargin", "bottomMargin"))):
        placements = [((12, 30), f"12 pt across in {across}, 30 pt down in {down}"),
                      (("left", "top"), f"aligned left in {across}, top in {down}"),
                      (("center", "center"), f"centred in {across} and in {down}"),
                      (("right", "bottom"), f"aligned right in {across}, bottom in {down}")]
        for k, ((x, y), label) in enumerate(placements):
            cases.append((f"48 x 24 pt, {label}",
                          picture(start + k, MARGIN_SIZE, (across, x), (down, y))))
    return Doc(
        "E-anchor-margin",
        "Where Word puts a floating picture placed from the margins (relativeFrom margin) and "
        "from the margin areas (leftMargin, rightMargin, topMargin, bottomMargin): offsets, "
        "aligned left and top, centred, aligned right and bottom; one picture to a page, the "
        "margins 72 pt on the left and top and 144 pt on the right and bottom, no wrapping",
        paged_cases(cases) + para(run("End of the document.")),
        media=(ANCHOR_PICTURE,),
        last_section=wide_margins(),
    )


def anchor_column_character() -> Doc:
    # Each picture lies 18 pt below the top of its paragraph, below the paragraph's one line
    # and within its 60 pt of space after; the anchor's run is in the middle of the line.
    def anchored(n: int, across: tuple[str, float | str], **props) -> str:
        picture = floating_picture(n, ANCHOR_SIZE, across, ("paragraph", 18))
        return para(run(f"Words before the anchor of case {n:02d}, ") + picture
                    + run("and words after it."), space=spacing(after=60), **props)

    indented = {"left": 1440}
    cases = [
        ("0 pt from the character of the anchor, in the middle of its line",
         anchored(1, ("character", 0))),
        ("36 pt from the character of the anchor", anchored(2, ("character", 36))),
        ("aligned left against the character of the anchor", anchored(3, ("character", "left"))),
        ("centred on the character of the anchor", anchored(4, ("character", "center"))),
        ("aligned right against the character of the anchor",
         anchored(5, ("character", "right"))),
        ("36 pt from the column, in a paragraph indented 72 pt",
         anchored(6, ("column", 36), ind=indented)),
        ("36 pt from the margin, in a paragraph indented like case 06's (to compare)",
         anchored(7, ("margin", 36), ind=indented)),
    ]
    body = "".join(para(run(f"Case {n:02d}: {label}"), keep_next=True) + content
                   for n, (label, content) in enumerate(cases, 1))
    return Doc(
        "E-anchor-column-character",
        "Where Word puts a floating picture of 96 x 48 pt placed across from the character of "
        "its anchor in the middle of a line (offsets of 0 and 36 pt, aligned left, centred "
        "and right) and from the column of a paragraph indented 72 pt, beside the margin; "
        "each 18 pt below its paragraph's top, no wrapping",
        body + para(run("End of the document.")),
        media=(ANCHOR_PICTURE,),
    )


def case_lines(n: int, count: int, anchor_line: int, objects: str, **props) -> str:
    """A paragraph of count lines broken by w:br, Case NN line 1 to count, with the objects'
    runs at the end of line anchor_line."""
    content = ""
    for k in range(1, count + 1):
        held = k == anchor_line
        content += (line_break_run() if k > 1 else "") + run(
            f"Case {n:02d} line {k}" + (" holds the anchor" if held else ""))
        content += objects if held else ""
    return para(content, **props)


def five_lines(n: int, anchor_line: int, objects: str, **props) -> str:
    """A paragraph of five lines broken by w:br (case_lines())."""
    return case_lines(n, 5, anchor_line, objects, **props)


# Where the pictures of E-anchor-paragraph-line lie across: to the right of the lines, the
# second of two side by side.
FIRST_ACROSS, SECOND_ACROSS = 240, 348


def anchor_paragraph_line() -> Doc:
    def picture(n: int, down: tuple[str, float | str], across: float = FIRST_ACROSS) -> str:
        return floating_picture(n, ANCHOR_SIZE, ("margin", across), down)

    cases = [
        ("24 pt below the top of its paragraph of five lines, anchored in line 1", 1,
         picture(1, ("paragraph", 24)), None),
        ("12 pt below the top of line 3 of five, which holds the anchor", 3,
         picture(2, ("line", 12)), None),
        ("aligned top against its paragraph of five lines", 1,
         picture(3, ("paragraph", "top")), None),
        ("centred on its paragraph of five lines", 1, picture(4, ("paragraph", "center")), None),
        ("aligned bottom against its paragraph of five lines", 1,
         picture(5, ("paragraph", "bottom")), None),
        ("aligned top against line 3, which holds the anchor", 3,
         picture(6, ("line", "top")), None),
        ("centred on line 3, which holds the anchor", 3, picture(7, ("line", "center")), None),
        ("aligned bottom against line 3, which holds the anchor", 3,
         picture(8, ("line", "bottom")), None),
        ("A 0 pt below the top of a paragraph with 24 pt before, B 0 pt below line 1", 1,
         picture(9, ("paragraph", 0)) + picture(10, ("line", 0), SECOND_ACROSS), 24),
    ]
    # An empty line of exact 36 pt between each label and its paragraph, without space after:
    # the 24 pt before of case 09 are laid out, and no picture placed above its paragraph
    # reaches the label. Each paragraph of five lines is kept on one page (w:keepLines).
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), keep_next=True)
        + para("", space=spacing(line=("exact", 36)), keep_next=True)
        + five_lines(n, line, objects, space=spacing(before=before, after=36),
                     keep_lines=True)
        for n, (label, line, objects, before) in enumerate(cases, 1))
    # Case 10: a page of exact 12 pt lines holds 58; after the label and 49 filler lines, 8
    # lines of the paragraph of 20 stay on the page and 12 go on to the next, where line 14,
    # the sixth, holds the anchor. Without widow control, the split falls there whatever the
    # rule.
    split = ""
    for k in range(1, 21):
        split += (line_break_run() if k > 1 else "") + run(
            f"Case 10 line {k}" + (" holds the anchor" if k == 14 else ""))
        if k == 14:
            split += (picture(11, ("paragraph", 0))
                      + picture(12, ("line", 0), SECOND_ACROSS))
    body += (page_para(run("Case 10: 20 lines over two pages; A 0 pt below the paragraph, "
                           "B 0 pt below line 14"), page_break_before=True)
             + filler(49, "Filler line 1 of case 10")
             + page_para(split, widow_control=False))
    return Doc(
        "E-anchor-paragraph-line",
        "Where Word puts a floating picture of 96 x 48 pt placed down from its paragraph and "
        "from the line of its anchor (line 3 of five): offsets, aligned top, centred and "
        "bottom; from a paragraph with 24 pt before, beside one from its line; and from a "
        "paragraph split over two pages, anchored in its later part; no wrapping",
        body + para(run("End of the document.")),
        media=(ANCHOR_PICTURE,),
    )


# The pages of E-anchor-inside-outside: four cases, each on an odd and on the next, even
# page, in a section without a gutter and then in one with a gutter of 36 pt.
INSIDE_OUTSIDE = (
    ("12 pt from insideMargin both ways", ("insideMargin", 12), ("insideMargin", 12)),
    ("12 pt from outsideMargin both ways", ("outsideMargin", 12), ("outsideMargin", 12)),
    ("aligned inside against the margins", ("margin", "inside"), ("margin", "inside")),
    ("aligned outside against the margins", ("margin", "outside"), ("margin", "outside")),
)
GUTTER = 720


def anchor_inside_outside(mirror: bool) -> Doc:
    cases, n = [], 1
    for gutter in (0, GUTTER):
        for label, across, down in INSIDE_OUTSIDE:
            for parity in ("odd", "even"):
                where = f"page {n}, {parity}" + (", gutter" if gutter else "")
                cases.append((f"{label}; {where}",
                              floating_picture(n, MARGIN_SIZE, across, down)))
                n += 1
    # Section 1 holds the pages without a gutter; section 2, those with one, starts on a new
    # page of its own.
    half = len(cases) // 2
    body = (paged_cases(cases[:half], sect=wide_margins())
            + paged_cases(cases[half:], first=half + 1))
    suffix = "-mirror" if mirror else ""
    settings = "with" if mirror else "without"
    return Doc(
        f"E-anchor-inside-outside{suffix}",
        "Where Word puts a floating picture of 48 x 24 pt placed from the inside and outside "
        "margin areas (insideMargin, outsideMargin) and aligned inside and outside against the "
        "margins, across and down, each on an odd and an even page, without a gutter and with "
        f"one of 36 pt; {settings} mirrored margins (w:mirrorMargins), the margins 72 pt on "
        "the left and top and 144 pt on the right and bottom, no wrapping",
        body + para(run("End of the document.")),
        media=(ANCHOR_PICTURE,),
        last_section=wide_margins(gutter=GUTTER),
        mirror_margins=mirror,
    )


# The pictures of E-anchor-stack: dark and light grey PNG pictures drawn 96 x 48 pt, the
# second 48 pt to the right of and 24 pt below the first, so that they overlap by a quarter.
DARK_PICTURE = ("image1.png", grey_png(128, 64, 64))
LIGHT_PICTURE = ("image2.png", grey_png(128, 64, 208))


def stack_text(n: int) -> str:
    """The five lines of text that a case's pictures lie under or over."""
    return lines([f"Text of case {n:02d}, which the pictures lie over or under, line {k}"
                  for k in range(1, 6)])


def anchor_stack() -> Doc:
    def picture(n: int, name: str, at: int, height: int, behind: bool = False) -> str:
        return floating_picture(n, ANCHOR_SIZE, ("margin", 100 + 48 * at),
                                ("paragraph", 6 + 24 * at), name, behind=behind,
                                relative_height=height)

    low, high = 251659264, 251660288
    dark, light = DARK_PICTURE[0], LIGHT_PICTURE[0]
    cases = [
        ("dark in front of the text, higher relativeHeight, written first; light "
         "in front, lower", picture(1, dark, 0, high) + picture(2, light, 1, low), None),
        ("dark in front, higher relativeHeight, written second; light in front, lower",
         picture(4, light, 1, low + 2048) + picture(3, dark, 0, high + 2048), None),
        ("both behind the text (behindDoc), dark of the higher relativeHeight written "
         "first", picture(5, dark, 0, high + 4096, True)
         + picture(6, light, 1, low + 4096, True), None),
        ("dark behind the text, higher relativeHeight; light in front of the text, "
         "lower", picture(7, dark, 0, high + 6144, True)
         + picture(8, light, 1, low + 6144), None),
        ("dark behind the text, under a paragraph shaded D9D9D9",
         picture(9, dark, 0, high + 8192, True), GREY),
        ("dark in front of the text, over a paragraph shaded D9D9D9 (to compare)",
         picture(10, dark, 0, high + 10240), GREY),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), keep_next=True, page_break_before=n > 1)
        + para(objects + stack_text(n), shading=shading)
        for n, (label, objects, shading) in enumerate(cases, 1))
    return Doc(
        "E-anchor-stack",
        "In which order Word stacks overlapping floating pictures of 96 x 48 pt, dark and "
        "light grey: by relativeHeight or by the order they are written in, in front of and "
        "behind the text (behindDoc), a picture behind the text with a higher relativeHeight "
        "than one in front, and a picture behind and in front of a shaded paragraph; one case "
        "to a page, no wrapping",
        body + para(run("End of the document.")),
        media=(DARK_PICTURE, LIGHT_PICTURE),
    )


def anchor_in_cell() -> Doc:
    def case(n: int, in_cell: bool) -> str:
        picture = floating_picture(n, ANCHOR_SIZE, ("column", 36), ("paragraph", 12),
                                   layout_in_cell=in_cell)
        second = (para(run(f"Cell 2, its first paragraph, case {n:02d}"))
                  + para(picture + run("Cell 2, the anchor's paragraph"))
                  + numbered_lines("Cell 2 line", 4))
        return rule_table([[cell(para(run(f"Cell 1 of case {n:02d}"))), cell(second)]],
                          HALF_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True)

    cases = [(f"layoutInCell {int(flag)}; 36 pt from the column, 12 pt below the paragraph",
              flag) for flag in (True, False)]
    body = "".join(para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1)
                   + case(n, flag) + para(run(f"The paragraph after the table of case {n:02d}."))
                   for n, (label, flag) in enumerate(cases, 1))
    return Doc(
        "E-anchor-in-cell",
        "Where Word puts a floating picture of 96 x 48 pt anchored in the second paragraph of "
        "the second cell of a table, 36 pt across from the column and 12 pt down from the "
        "paragraph, with layoutInCell 1 and 0; one case to a page, no wrapping",
        body + para(run("End of the document.")),
        media=(ANCHOR_PICTURE,),
    )


# The shadow of E-anchor-effects (ECMA-376 Part 1, §20.1.8.49): black at half opacity,
# blurred 12 pt and cast 6 pt down (dir 90 degrees). It reaches 12 pt past the picture on the
# left and right, 6 pt above it and 18 pt below it, the effect extent written with it.
SHADOW = ('<a:effectLst><a:outerShdw blurRad="152400" dist="76200" dir="5400000" '
          'rotWithShape="0"><a:srgbClr val="000000"><a:alpha val="50000"/></a:srgbClr>'
          "</a:outerShdw></a:effectLst>")
SHADOW_REACH = (12, 6, 12, 18)


def anchor_effects() -> Doc:
    def picture(n: int, across: float | str, down: float | str, shadow: bool) -> str:
        graphic_xml = drawing_picture("image1.png", *ANCHOR_SIZE, SHADOW if shadow else "")
        return picture_run(anchored_drawing(
            n, *ANCHOR_SIZE, graphic_xml, across=("margin", across), down=("margin", down),
            effects=SHADOW_REACH if shadow else (0, 0, 0, 0)))

    cases = [
        ("a shadow, effect extent 12, 6, 12 and 18 pt; 144 pt across and down from the margins",
         picture(1, 144, 144, True)),
        ("no shadow, effect extent 0; 144 pt across and down from the margins (to compare)",
         picture(2, 144, 144, False)),
        ("the shadow and effect extent of case 01; aligned left and top against the margins",
         picture(3, "left", "top", True)),
    ]
    return Doc(
        "E-anchor-effects",
        "Whether the offsets and the alignment of a floating picture of 96 x 48 pt place its "
        "frame or the box its effects reach: a shadow with an effect extent (wp:effectExtent) "
        "of 12 pt left and right, 6 pt at the top and 18 pt at the bottom, 144 pt from the "
        "margins and aligned left and top, and the picture without them; one picture to a "
        "page, no wrapping",
        paged_cases(cases) + para(run("End of the document.")),
        media=(ANCHOR_PICTURE,),
    )


# The six lines at the top of each page of E-anchor-header, which run under the header's
# picture of case 02 (300 to 396 pt across, 80 to 128 pt down); the first holds objects.
def header_body_lines(page: int, objects: str = "") -> str:
    return "".join(para((objects if k == 1 else "")
                        + run(f"Body text of page {page}, line {k}, that runs on across the "
                              "page under the header's picture"))
                   for k in range(1, 7))


def anchor_header() -> Doc:
    corner = floating_picture(1, MARGIN_SIZE, ("page", 12), ("page", 12))
    over_body = floating_picture(2, ANCHOR_SIZE, ("page", 300), ("page", 80))
    under_header = floating_picture(3, ANCHOR_SIZE, ("page", 120), ("page", 24), behind=True)
    shaded = f'<w:shd w:val="clear" w:color="auto" w:fill="{GREY}"/>'
    header = (
        para(corner + over_body + run("Header text over the width of the page, under which "
                                      "the body's picture of case 03 lies"))
        + rule_table([[cell(para(run("Shaded header table, cell 1")), shaded),
                       cell(para(run("Shaded header table, cell 2")), shaded)]],
                     HALF_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True)
        + spacer(2)
    )
    labels = [
        "a header picture, 12 pt across and down from the page's corner, on 3 pages",
        "a header picture in front of the text, at 300 and 80 pt, over the body's text",
        "a body picture behind the text, at 120 and 24 pt, under the header's text and table",
    ]
    body = (header_body_lines(1, under_header)
            + "".join(para(run(f"Case {n:02d}: {label}")) for n, label in enumerate(labels, 1))
            + "".join(para(page_break_run()) + header_body_lines(page) for page in (2, 3)))
    return Doc(
        "E-anchor-header",
        "Where and in which layer Word draws floating pictures anchored in the header: one "
        "placed from the page's corner on three pages, and one in front of the text over the "
        "body's text; and a picture of the body behind the text under the header's text and "
        "a shaded header table; no wrapping",
        body + para(run("End of the document.")),
        media=(ANCHOR_PICTURE,),
        headers=(header_part("header1.xml", header),),
        last_section=section(refs=(("headerReference", "default", "header1.xml"),)),
    )


# The pictures of E-anchor-paragraph-spacing and E-anchor-paragraph-header-note: 72 x 36 pt,
# A 216 pt and B 324 pt from the left margin, beside short lines of text.
SPACING_PICTURE = ("image1.png", grey_png(96, 48))
SPACING_SIZE = (72, 36)


def side_by_side(n: int, first: str = "paragraph") -> str:
    """Picture A, 0 pt down from the top of its paragraph (or, with first "box", nothing: a
    box of docPr id n takes its place), and picture B, 0 pt down from the top of its line;
    their docPr ids are n and n + 1."""
    a = floating_picture(n, SPACING_SIZE, ("margin", 216), ("paragraph", 0))
    b = floating_picture(n + 1, SPACING_SIZE, ("margin", 324), ("line", 0))
    return (a if first == "paragraph" else "") + b


def anchor_paragraph_spacing() -> Doc:
    # #314's comment of 2026-11-16, cases 1 to 3, and #465's question for the CFPB letters,
    # whose centred box sits in a paragraph of exact 12 pt lines after one with 2 pt after.
    spaced = para_style("Spaced", '<w:spacing w:before="240"/><w:contextualSpacing/>')

    def box(n: int) -> str:
        """E-textbox-from-paragraph's box: one line centred down, insets 0 at the top and
        bottom, 144 pt from the margin, 0 pt down from its paragraph."""
        return shape_run(anchored_drawing(n, 144, 36, wps_shape(
            144, 36, para(run("One line")), anchor="ctr", insets=(7.2, 0, 7.2, 0)),
            across=("margin", 144), down=("paragraph", 0)))

    def anchor(n: int, objects: str, **props) -> str:
        space = props.pop("space", None)
        return para(objects + run(f"The anchor of case {n:02d}."),
                    space=space or spacing(after=48), **props)

    exact = ("exact", 12)
    body = (
        para(run("Pictures A are 0 pt below their paragraph's top, pictures B 0 pt below "
                 "their line's top."))
        + para(run("Case 01, on the next page: 12 pt before, at the top after a page break; "
                   "A and B"))
        + para(page_break_run())
        + anchor(1, side_by_side(1), space=spacing(before=12, after=48))
        + para(run("Case 02: two paragraphs of a style, 12 pt before, contextual spacing; "
                   "A and B in the second"), keep_next=True)
        + para(run("The first paragraph of the style, case 02."), p_style="Spaced",
               keep_next=True)
        + anchor(2, side_by_side(3), p_style="Spaced")
        + para(run("Case 03: a paragraph with 24 pt after, then the anchor's with 6 pt "
                   "before; A and B"), keep_next=True)
        + para(run("Above case 03: 24 pt after."),
               space=spacing(after=24), keep_next=True)
        + anchor(3, side_by_side(5), space=spacing(before=6, after=48))
        + para(run("Case 04: a box centred down, 0 pt below its paragraph, after 2 pt "
                   "after; B"), keep_next=True)
        + para(run("Above case 04: 2 pt after."),
               space=spacing(after=2), keep_next=True)
        + anchor(4, box(7) + side_by_side(7, "box"))
        + para(run("Case 05: the box of case 04 in exact 12 pt lines, after such a line; B"),
               keep_next=True)
        + para(run("Above case 05: exact 12 pt."),
               space=spacing(line=exact), keep_next=True)
        + anchor(5, box(9) + side_by_side(9, "box"), space=spacing(after=48, line=exact))
        + para(run("Case 06: the box in exact 12 pt lines, after one with 2 pt after; B"),
               keep_next=True)
        + para(run("Above case 06: exact 12 pt, 2 pt after."),
               space=spacing(after=2, line=exact), keep_next=True)
        + anchor(6, box(11) + side_by_side(11, "box"), space=spacing(after=48, line=exact))
    )
    return Doc(
        "E-anchor-paragraph-spacing",
        "Where Word puts a floating picture of 72 x 36 pt placed 0 pt down from its paragraph, "
        "beside one 0 pt down from its line: in a paragraph with 12 pt before at the top of a "
        "page after a page break, in the second of two paragraphs with w:contextualSpacing, "
        "and after a paragraph with 24 pt after; and a text box of 144 x 36 pt centred down, "
        "0 pt from its paragraph, after a paragraph with 2 pt after, in exact 12 pt lines and "
        "both; no wrapping",
        body + para(run("End of the document.")),
        styles=spaced,
        media=(SPACING_PICTURE,),
    )


def anchor_paragraph_header_note() -> Doc:
    # #314's comment of 2026-11-16, cases 4 and 5: the anchor's paragraph with 12 pt before,
    # second in the header, second in a footnote, and first in a footnote, under the
    # separator. The body starts with an empty line of exact 48 pt, below which the header's
    # pictures end.
    header = (para(run("Header paragraph 1"))
              + para(side_by_side(1) + run("Header paragraph 2, 12 pt before"),
                     space=spacing(before=12)))
    second = (note(run(" Note 1, paragraph 1."))
              + para(side_by_side(3) + run("Note 1, paragraph 2, 12 pt before"),
                     p_style="FootnoteText", space=spacing(before=12)))
    first = note(side_by_side(5) + run(" Note 2, paragraph 1, 12 pt before"),
                 space=spacing(before=12))
    body = (
        para("", space=spacing(line=("exact", 48)))
        + para(run("Pictures A are 0 pt below their paragraph's top, pictures B 0 pt below "
                   "their line's top."))
        + para(run("Case 01: the header's second paragraph, 12 pt before, holds A and B"))
        + para(run("Case 02: footnote 1's second paragraph, 12 pt before, holds A and B; "
                   "reference") + note_reference(1))
        + para("", space=spacing(line=("exact", 48)), page_break_before=True)
        + para(run("Case 03: footnote 2's first paragraph, 12 pt before, holds A and B; "
                   "reference") + note_reference(2))
    )
    return Doc(
        "E-anchor-paragraph-header-note",
        "Where Word puts a floating picture of 72 x 36 pt placed 0 pt down from its paragraph, "
        "beside one 0 pt down from its line, when the paragraph has 12 pt before: second in "
        "the header, second in a footnote, and first in a footnote, under the separator; "
        "each note on a page of its own, no wrapping",
        body + para(run("End of the document.")),
        media=(SPACING_PICTURE,),
        headers=(header_part("header1.xml", header),),
        last_section=section(refs=(("headerReference", "default", "header1.xml"),)),
        footnotes=(second, first),
    )


def header_cut_first_picture() -> Doc:
    # #548, question 6, as written: E-header-cut-first-line with an inline picture 400 pt
    # tall, more than 0.4 of A4 (336.8 pt), for the first line of the header and the footer.
    # Each is at least 412 pt tall, the picture's line and a line of 12 pt: the header ends
    # 447.4 pt or more below the top edge, the footer starts 394.5 pt or less below it, and
    # together they leave the body no room.
    def story(kind: str, n: int) -> str:
        picture = picture_run(inline_drawing(n, 72, 400, drawing_picture("image1.png", 72, 400)))
        return para(picture) + page_para(run(f"{kind} line 2"))

    cases = [("header and footer of an inline picture 400 pt tall, then a 12 pt line",
              story("header", 1), story("footer", 2), {})]
    body, parts, last = cut_sections(cases)
    return Doc(
        "E-header-cut-first-picture",
        "What Word keeps of a header and a footer that leave the body no room when their "
        "first line holds an inline picture 400 pt tall, more than 0.4 of the page, followed "
        "by a line of exact 12 pt",
        body,
        headers=parts,
        last_section=last,
        media=(("image1.png", grey_png(96, 533)),),
    )


def vml_frame(name: str, shape_id: str, style: str, *, wrap: str | None = None,
              first: bool = False, shape_attrs: str = "", image_attrs: str = "",
              children: str = "", typed: bool = True) -> str:
    """A run holding a VML picture as vml_picture() writes it, with further attributes of its
    v:shape and of its v:imagedata, children of the v:shape before the v:imagedata (such as a
    v:stroke), and, unless typed, no type: a v:shape of VML's defaults, not the picture
    frame."""
    shape_type = PICTURE_FRAME if first else ""
    kind = ' type="#_x0000_t75"' if typed else ""
    wrap_xml = f'<w10:wrap type="{wrap}"/>' if wrap else ""
    return (f'<w:r><w:pict>{shape_type}<v:shape id="{shape_id}"{kind} style="{style}"'
            f'{shape_attrs}>{children}<v:imagedata r:id="{media_id(name)}" o:title=""'
            f"{image_attrs}/>{wrap_xml}</v:shape></w:pict></w:r>")


def vml_floating(name: str, shape_id: str, size: tuple[float, float], z: int,
                 across: tuple[str, float | str], down: tuple[str, float | str],
                 extra: str = "", wrap: str = "none", **options) -> str:
    """A run holding a floating VML picture of this w10:wrap (none: not wrapped); size in points;
    across and down as (mso-position-*-relative, margin-left or margin-top in points, or an
    mso-position-* value); extra CSS after the rest; options of vml_frame()."""
    style = f"position:absolute;width:{size[0]:g}pt;height:{size[1]:g}pt;z-index:{z}"
    for axis, side, (relative, value) in (("horizontal", "left", across),
                                          ("vertical", "top", down)):
        if isinstance(value, str):
            style += f";mso-position-{axis}:{value}"
        else:
            style += f";margin-{side}:{value:g}pt"
        style += f";mso-position-{axis}-relative:{relative}"
    return vml_frame(name, shape_id, style + extra, wrap=wrap, **options)


def vml_anchor_relative() -> Doc:
    def picture(n: int, across: tuple[str, float], down: tuple[str, float]) -> str:
        return vml_floating("image1.png", f"r{n}", MARGIN_SIZE, n, across, down, first=n == 1)

    text_case = para(run("The anchor of case 01, indented 72 pt: ")
                     + picture(1, ("text", 36), ("text", 18)) + run("its paragraph's one line."),
                     ind={"left": 1440}, space=spacing(after=36))
    char_line = five_lines(2, 3, picture(2, ("char", 12), ("line", 18)),
                           space=spacing(after=36), keep_lines=True)
    anchored = (para(run("Case 01: 36 pt from text across, 18 pt from text down, indented "
                         "72 pt"), keep_next=True) + text_case
                + para(run("Case 02: 12 pt from char across, 18 pt from line down, line 3 of "
                           "five"), keep_next=True)
                + char_line)
    # Cases 01 and 02 are on page 1, each later case on a page of its own: case n on page
    # n - 1, so that the inner and outer margin areas come on an even and an odd page.
    cases = []
    for n, (across, down) in enumerate((("left-margin-area", "top-margin-area"),
                                        ("right-margin-area", "bottom-margin-area"),
                                        ("inner-margin-area", "inner-margin-area"),
                                        ("inner-margin-area", "inner-margin-area"),
                                        ("outer-margin-area", "outer-margin-area"),
                                        ("outer-margin-area", "outer-margin-area")), 3):
        parity = "odd" if (n - 1) % 2 else "even"
        areas = f"{across} both ways" if across == down else f"{across} and {down}"
        cases.append((f"12 pt from {areas}; page {n - 1}, {parity}",
                      picture(n, (across, 12), (down, 12))))
    body = anchored + paged_cases(cases, first=3, new_page=True)
    return Doc(
        "E-vml-anchor-relative",
        "Where Word puts a floating VML picture of 48 x 24 pt placed by offsets from text, "
        "char and line, and from the margin areas (left-, right-, top-, bottom-, inner- and "
        "outer-margin-area) across and down, the inner and outer ones on an even and an odd "
        "page; the margins 72 pt on the left and top and 144 pt on the right and bottom, no "
        "wrapping",
        body + para(run("End of the document.")),
        media=(ANCHOR_PICTURE,),
        last_section=wide_margins(),
    )


def vml_anchor_align() -> Doc:
    # MS-OI29500 says Word ignores margin-left when a picture is aligned (§19.1.2.1(dddd)) and
    # adds left and margin-left (§19.1.2.1(hh)); every aligned picture here has a margin-left
    # and a margin-top of 36 pt.
    offsets = ";margin-left:36pt;margin-top:36pt"

    def picture(n: int, across: str, down: str) -> str:
        return vml_floating("image1.png", f"a{n}", ANCHOR_SIZE, n, ("margin", across),
                            ("margin", down), offsets, first=n == 1)

    cases = [
        ("aligned left and top against the margins", picture(1, "left", "top")),
        ("centred across and down the margins", picture(2, "center", "center")),
        ("aligned right and bottom against the margins", picture(3, "right", "bottom")),
    ]
    for n, kind in enumerate(("inside", "inside", "outside", "outside"), 4):
        parity = "even" if n % 2 == 0 else "odd"
        cases.append((f"aligned {kind} across and down against the margins; page {n}, {parity}",
                      picture(n, kind, kind)))
    style = ("position:absolute;left:36pt;margin-left:36pt;margin-top:36pt;width:96pt;"
             "height:48pt;z-index:8;mso-position-horizontal-relative:margin;"
             "mso-position-vertical-relative:margin")
    cases.append(("not aligned: left and margin-left of 36 pt each, margin-top of 36 pt",
                  vml_frame("image1.png", "a8", style, wrap="none")))
    return Doc(
        "E-vml-anchor-align",
        "Where Word puts a floating VML picture of 96 x 48 pt aligned against the margins "
        "(mso-position-horizontal left, center, right, inside, outside; mso-position-vertical "
        "top, center, bottom, inside, outside) that also has a margin-left and margin-top of "
        "36 pt, the inside and outside ones on an even and an odd page, and one placed by "
        "left and margin-left together; one picture to a page, the margins 72 pt on the left "
        "and top and 144 pt on the right and bottom, no wrapping",
        paged_cases(cases) + para(run("End of the document.")),
        media=(ANCHOR_PICTURE,),
        last_section=wide_margins(),
    )


# The z-index values Word writes for pictures behind the text: negative ones, the first of
# them -251658240.
BEHIND_Z = -251658240


def vml_stack() -> Doc:
    def picture(n: int, name: str, at: int, z: int) -> str:
        return vml_floating(name, f"s{n}", ANCHOR_SIZE, z, ("margin", 100 + 48 * at),
                            ("text", 6 + 24 * at), first=n == 1)

    dark, light = DARK_PICTURE[0], LIGHT_PICTURE[0]
    cases = [
        ("behind the text: dark of z-index -251658240 written first, light of -251657216",
         picture(1, dark, 0, BEHIND_Z) + picture(2, light, 1, BEHIND_Z + 1024)),
        ("the same z-index values, the dark picture written second",
         picture(4, light, 1, BEHIND_Z + 1024) + picture(3, dark, 0, BEHIND_Z)),
        ("both in front of the text: dark of z-index 2 written first, light of 1 second",
         picture(5, dark, 0, 2) + picture(6, light, 1, 1)),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), keep_next=True, page_break_before=n > 1)
        + para(objects + stack_text(n))
        for n, (label, objects) in enumerate(cases, 1))
    return Doc(
        "E-vml-stack",
        "In which order Word stacks overlapping floating VML pictures of 96 x 48 pt, dark and "
        "light grey: two behind the text with different negative z-index values, written in "
        "either order, and two in front of it; one case to a page, no wrapping",
        body + para(run("End of the document.")),
        media=(DARK_PICTURE, LIGHT_PICTURE),
    )


def pattern_rows() -> list[list[bool]]:
    """A chequerboard of 10 x 10 cells, each two modules wide and one tall, with the 2 x 2
    cells of the top left corner all dark: cropping a tenth from a side takes one row or
    column of cells away, and the corner shows how the picture is turned or flipped."""
    return [[(x // 2 < 2 and y < 2) or (x // 2 + y) % 2 == 0 for x in range(20)]
            for y in range(10)]


# The picture of the VML crop, rotation and effects documents: 200 x 100 px, drawn 144 x 72 pt.
PATTERN_PICTURE = ("image1.png", bitmap_png(pattern_rows(), 10))
PATTERN_SIZE = (144, 72)


def vml_crop_rotate() -> Doc:
    # Each picture lies 144 pt from the left margin and 0 pt below its paragraph's top; an
    # empty line of 48 pt above the paragraph and 108 pt after it leave room for a picture
    # turned by 90 degrees, which reaches 36 pt above and below its frame.
    def picture(n: int, extra: str = "", image_attrs: str = "") -> str:
        return vml_floating("image1.png", f"c{n}", PATTERN_SIZE, n, ("margin", 144),
                            ("text", 0), extra, first=n == 1, image_attrs=image_attrs)

    cases = [
        ("not cropped, not turned (to compare)", picture(1)),
        ('cropleft "0.1"', picture(2, image_attrs=' cropleft="0.1"')),
        ('cropleft "6554f", a tenth in units of 1/65536',
         picture(3, image_attrs=' cropleft="6554f"')),
        ('croptop "0.1"', picture(4, image_attrs=' croptop="0.1"')),
        ('cropright "6554f"', picture(5, image_attrs=' cropright="6554f"')),
        ('cropbottom "0.1"', picture(6, image_attrs=' cropbottom="0.1"')),
        ('cropleft "-0.1", negative', picture(7, image_attrs=' cropleft="-0.1"')),
        ("rotation:90, in degrees", picture(8, ";rotation:90")),
        ("rotation:5898240fd, 90 degrees in 1/65536 degree units",
         picture(9, ";rotation:5898240fd")),
        ("flip:x", picture(10, ";flip:x")),
        ("flip:y", picture(11, ";flip:y")),
        ("flip:x y", picture(12, ";flip:x y")),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), keep_next=True)
        + para("", space=spacing(line=("exact", 48)), keep_next=True)
        + para(objects + run(f"The anchor of case {n:02d}."), space=spacing(after=108))
        for n, (label, objects) in enumerate(cases, 1))
    return Doc(
        "E-vml-crop-rotate",
        "How Word crops, turns and flips a floating VML picture of 144 x 72 pt, a "
        "chequerboard of 10 x 10 cells with a dark corner at the top left: cropleft, croptop, "
        "cropright and cropbottom as decimal fractions and in units of 1/65536, a negative "
        "cropleft, rotation:90 in degrees and in 1/65536 degree units, flip:x, flip:y and flip:x "
        "y; no wrapping",
        body + para(run("End of the document.")),
        media=(PATTERN_PICTURE,),
    )


def vml_px_effects() -> Doc:
    pattern = "width:144pt;height:72pt"
    cases = [
        ("a size in pixels, width:96px;height:48px",
         vml_frame("image1.png", "x1", "width:96px;height:48px", first=True)),
        ("the size in points, width:72pt;height:36pt (to compare)",
         vml_frame("image1.png", "x2", "width:72pt;height:36pt")),
        ('washed out: gain "19661f" and blacklevel "22938f" (0.3 and 0.35)',
         vml_frame("image1.png", "x3", pattern,
                   image_attrs=' gain="19661f" blacklevel="22938f"')),
        ("the picture without gain or blacklevel (to compare)",
         vml_frame("image1.png", "x4", pattern)),
        ('an outline: stroked "t" and a v:stroke of 3 pt, black',
         vml_frame("image1.png", "x5", pattern, shape_attrs=' stroked="t"',
                   children='<v:stroke color="black" weight="3pt"/>')),
        ("a v:shape without a type, so of VML's defaults (stroked)",
         vml_frame("image1.png", "x6", pattern, typed=False)),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), keep_next=True)
        + para(run(f"Before the picture of case {n:02d} ") + picture + run(" after it."),
               space=spacing(after=12))
        for n, (label, picture) in enumerate(cases, 1))
    return Doc(
        "E-vml-px-effects",
        "How Word draws inline VML pictures: a size in pixels beside the same size in points, "
        "a picture washed out (gain and blacklevel) beside the same picture without them, one "
        "with an outline of 3 pt (stroked, v:stroke), and a v:shape without a type; the "
        "picture a chequerboard of 10 x 10 cells",
        body + para(run("End of the document.")),
        media=(PATTERN_PICTURE,),
    )


def vml_text_shape(element: str, shape_id: str, style: str, content: str, *,
                   props: str = "", textbox_style: str = "", first: bool = False) -> str:
    """A run of the run properties props holding a VML text box: a v:shape of the text box
    type (element "shape") or a v:rect or v:roundrect, of the CSS style, with a 0.5 pt
    outline and a v:textbox of the CSS textbox_style."""
    kind = ' type="#_x0000_t202"' if element == "shape" else ""
    shape_type = TEXT_BOX_TYPE if first else ""
    r_pr = f"<w:rPr>{props}</w:rPr>" if props else ""
    box_style = f' style="{textbox_style}"' if textbox_style else ""
    return (f'<w:r>{r_pr}<w:pict>{shape_type}<v:{element} id="{shape_id}"{kind} '
            f'style="{style}" strokeweight=".5pt"><v:textbox{box_style}><w:txbxContent>'
            f"{content}</w:txbxContent></v:textbox></v:{element}></w:pict></w:r>")


def textbox_vml_inline_shapes() -> Doc:
    # #521's comment of 2026-11-16: in E-textbox-vml-inline Word gives the line of an inline
    # VML text box 1.45 pt more above the baseline than the box is tall, and 1.66 pt more
    # width on its right. These cases change the line's font and size, the box's size and
    # its kind, each with 0 pt before; the line's runs, the box's run and the paragraph mark
    # are of the case's font and size, Calibri 11 pt where the label names none.
    box_text = para(run("Box text"))
    size = "width:216pt;height:90pt"

    def box(element: str, shape_id: str, style: str = size, content: str = box_text,
            **options):
        return lambda props: vml_text_shape(element, shape_id, style, content, props=props,
                                            **options)

    cases = [
        ("a box of 216 x 90 pt, the line in Calibri 11 pt (to compare)", None, 11,
         box("shape", "t1", first=True)),
        ("the same box, the line in Calibri 20 pt", None, 20, box("shape", "t2")),
        ("the same box, the line in Calibri 8 pt", None, 8, box("shape", "t3")),
        ("the same box, the line in Times New Roman 11 pt", "Times New Roman", 11,
         box("shape", "t4")),
        ("the same box, the line in Noto Sans 11 pt", "Noto Sans", 11, box("shape", "t5")),
        ("a box of 144 x 36 pt, the line in Calibri 11 pt", None, 11,
         box("shape", "t6", "width:144pt;height:36pt")),
        ("a box written 216 x 30 pt for three lines, mso-fit-shape-to-text", None, 11,
         box("shape", "t7", "width:216pt;height:30pt", box_lines("Box line", 3),
             textbox_style="mso-fit-shape-to-text:t")),
        ("a v:rect of 216 x 90 pt with a v:textbox", None, 11, box("rect", "t8")),
        ("a v:roundrect of 216 x 90 pt with a v:textbox", None, 11, box("roundrect", "t9")),
    ]
    body = ""
    for n, (label, font, points, make) in enumerate(cases, 1):
        # Calibri, the document default, is not written; every size is.
        props = rpr(font, points)[len("<w:rPr>"):-len("</w:rPr>")]
        body += (para(run(f"Case {n:02d}: {label}"), keep_next=True)
                 + para(run(f"Case {n:02d} ", font, points) + make(props)
                        + run(" after the box.", font, points), mark=props)
                 + para(run(f"The paragraph after case {n:02d}."), space=spacing(after=12)))
    return Doc(
        "E-textbox-vml-inline-shapes",
        "Where Word puts an inline VML text box and the text after it on its line: a box of "
        "216 x 90 pt in lines of Calibri 11, 20 and 8 pt, Times New Roman 11 pt and Noto Sans "
        "11 pt; in lines of Calibri 11 pt, a box of 144 x 36 pt, a box fitted to its text "
        "(mso-fit-shape-to-text), and a v:rect and a v:roundrect with a v:textbox; each in a "
        "paragraph with 0 pt before and a paragraph after it",
        body + para(run("End of the document.")),
    )


def hidden_drawings() -> Doc:
    # #592: wp:docPr hidden (ECMA-376 Part 1, §20.4.2.5) on DrawingML drawings, which the
    # model does not read; E-hidden-pictures hides pictures with w:vanish only. A VML picture
    # with visibility:hidden, which Word does not show, comes after them, and last a picture
    # whose wp:anchor itself is hidden, which MS-OI29500 2.1.1350 a says Word does not support
    # (it drops the attribute on save): a control that should be drawn and wrapped.
    inline_size, floating_size = (72, 36), (144, 72)
    fill = solid(BOX_FILL)

    def graphic_of(kind: str, n: int, size: tuple[float, float]) -> str:
        if kind == "picture":
            return drawing_picture("image1.png", *size)
        if kind == "text box":
            return wps_shape(*size, para(run(f"Box of case {n:02d}")), fill=fill)
        return wps_shape(*size, None, fill=fill)

    def in_run(kind: str, drawing: str) -> str:
        return (picture_run if kind == "picture" else shape_run)(drawing)

    def inline(n: int, kind: str, hidden: bool) -> str:
        return in_run(kind, inline_drawing(n, *inline_size, graphic_of(kind, n, inline_size),
                                            hidden=hidden))

    def floating(n: int, kind: str, wrap: str, hidden: bool) -> str:
        return in_run(kind, anchored_drawing(
            n, *floating_size, graphic_of(kind, n, floating_size), across=("margin", 0),
            down=("paragraph", 0), wrap=wrap, hidden=hidden))

    inline_cases = [("a visible inline picture (to compare)", "picture", False),
                    ("an inline picture, docPr hidden", "picture", True),
                    ("an inline text box, docPr hidden", "text box", True),
                    ("an inline shape without text, docPr hidden", "shape", True)]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), keep_next=True)
        + para(run(f"Before the drawing of case {n:02d} ") + inline(n, kind, hidden)
               + run(" after it."), space=spacing(after=12))
        for n, (label, kind, hidden) in enumerate(inline_cases, 1))
    square = wrap_square()
    floating_cases = [
        ("a visible floating picture, wrapped square (to compare)", "picture", square, False),
        ("a floating picture, docPr hidden, wrapped square", "picture", square, True),
        ("a floating text box, docPr hidden, wrapped square", "text box", square, True),
        ("a floating shape without text, docPr hidden, wrapped square", "shape", square, True),
        ("a floating picture, docPr hidden, not wrapped", "picture", "<wp:wrapNone/>", True),
        ("a floating text box, docPr hidden, not wrapped", "text box", "<wp:wrapNone/>", True),
        ("a floating shape without text, docPr hidden, not wrapped", "shape",
         "<wp:wrapNone/>", True),
    ]
    first = len(inline_cases) + 1
    objects = [(label, floating(n, kind, wrap, hidden))
               for n, (label, kind, wrap, hidden) in enumerate(floating_cases, first)]
    vml_style = ("position:absolute;margin-left:0;margin-top:0;width:144pt;height:72pt;"
                 "z-index:1;visibility:hidden;mso-position-horizontal-relative:margin;"
                 "mso-position-vertical-relative:text")
    objects.append(("a floating VML picture, visibility:hidden, wrapped square (to compare)",
                    vml_frame("image1.png", "h1", vml_style, wrap="square", first=True)))
    n = first + len(objects)
    objects.append(("a floating picture, hidden on wp:anchor, not on docPr, wrapped square",
                    picture_run(anchored_drawing(
                        n, *floating_size, drawing_picture("image1.png", *floating_size),
                        across=("margin", 0), down=("paragraph", 0), wrap=square,
                        anchor_hidden=True))))
    # Two floating cases to a page, the first of them on a new page.
    body += "".join(
        para(run(f"Case {n:02d}: {label}"), space=spacing(before=12), keep_next=True,
             page_break_before=(n - first) % 2 == 0)
        + para(anchor + run(wrap_text(n)), space=spacing(after=12))
        for n, (label, anchor) in enumerate(objects, first))
    return Doc(
        "E-hidden-drawings",
        "Whether Word draws, and wraps text around, DrawingML drawings whose wp:docPr is "
        "hidden: a picture, a text box and a shape inline, floating wrapped square and "
        "floating not wrapped, beside a visible picture inline and floating, a floating VML "
        "picture with visibility:hidden, and a floating picture whose wp:anchor is hidden, "
        "which Word does not support",
        body + para(run("End of the document.")),
        media=(("image1.png", grey_png(192, 96)),),
    )


# Batch 14, part C: lists, styles, and how Word reads unusual values.


# The list rules plan PR 11 leaves as hypotheses (#320). Every list has levels of their own
# formats, so a label shows the level that drew it.
def list_header() -> Doc:
    # Does a list in the header count afresh on each page or go on from the body's items, and
    # do the body's items count the header's? The header and the body name one instance.
    numbering = (abstract_num(0, "5C3A0C01", [level(0, "decimal", "%1.", left=720,
                                                     hanging=360)])
                 + num(1, 0))
    header = header_part(
        "header1.xml",
        para(run("Header item, the first of two (num 1, level 0)"), list_item=(1, 0))
        + para(run("Header item, the second of two (num 1, level 0)"), list_item=(1, 0)),
    )
    body = (
        para(run("Case 01: three items of num 1 in the body, two on page 1 and one on page 2; "
                 "the header holds two items of the same num 1"))
        + para(run("Body item, the first of three, on page 1"), list_item=(1, 0))
        + para(run("Body item, the second of three, on page 1"), list_item=(1, 0))
        + para(run("Body item, the third of three, on page 2"), list_item=(1, 0),
               page_break_before=True)
    )
    return Doc(
        "E-list-header",
        "How Word numbers a list in the header (two items) whose instance the body also uses "
        "(three items, on two pages): whether the header counts afresh on each page or goes "
        "on from the body, and whether the body counts the header's items",
        body,
        numbering=numbering,
        headers=(header,),
        last_section=section(refs=(("headerReference", "default", "header1.xml"),)),
    )


def own_levels() -> list[str]:
    """Three levels each showing only its own number: 1., A. and a)."""
    return [level(0, "decimal", "%1.", left=720, hanging=360),
            level(1, "upperLetter", "%2.", left=1440, hanging=360),
            level(2, "lowerLetter", "%3)", left=2160, hanging=360)]


def list_own_level() -> Doc:
    # Since #292 no reference shows what an item at level 1 shows after one at level 2 when
    # level 1 has had no item, or an item at level 0 after deeper ones.
    numbering = (abstract_num(0, "5C3A0C11", own_levels())
                 + abstract_num(1, "5C3A0C12", own_levels()) + num(1, 0) + num(2, 1))
    items = [
        (1, 2, "list A, level 2, its first item"),
        (1, 1, "list A, level 1, after the item at level 2, none at level 1 before"),
        (1, 0, "list A, level 0, after items at levels 2 and 1, none at level 0 before"),
        (1, 1, "list A, level 1, after the item at level 0"),
        (2, 2, "list B, level 2, its first item"),
        (2, 0, "list B, level 0, after the item at level 2, none at levels 1 and 0"),
        (2, 1, "list B, level 1, after the item at level 0"),
    ]
    body = "".join(para(run(f"Case {n:02d}: {label}"), list_item=(num_id, ilvl))
                   for n, (num_id, ilvl, label) in enumerate(items, 1))
    return Doc(
        "E-list-own-level",
        "What the labels of lists whose levels each show only their own number (1., A. and "
        "a)) count when the first item is at level 2: an item at level 1 and one at level 0 "
        "that had no item before, in two lists",
        body,
        numbering=numbering,
    )


def long_template(length: int) -> str:
    """A level text of length characters: %1. and then blocks of ten characters, each ending
    in the number of characters up to its end, so that a label cut short shows where."""
    template = "%1. --0010"
    while len(template) < length:
        template += f" -----{len(template) + 10:04d}"
    if len(template) != length:
        raise ValueError(f"a level text of {length} characters is not made of blocks of ten")
    return template


def list_long_template(length: int) -> Doc:
    # A document per length: a file Word refuses for one costs nothing of the other.
    numbering = (abstract_num(0, "5C3A0C21", [level(0, "decimal", long_template(length),
                                                     left=720, hanging=360)])
                 + num(1, 0))
    body = para(run(f"Case 01: the text of the item, whose level's w:lvlText has {length} "
                    "characters"), list_item=(1, 0))
    body += para(run("Case 02: a paragraph after the list"))
    return Doc(
        "E-list-long-template" + ("" if length == 300 else f"-{length}"),
        f"Whether Word shows a list label whose w:lvlText has {length} characters (%1. and then "
        "blocks of ten characters, each ending in the count of characters up to its end) "
        "whole, cuts it, or refuses the document",
        body,
        numbering=numbering,
    )


# Characters of #320 in a w:lvlText, as character references (attribute-value normalisation
# would turn a literal tab or line feed into a space); XML 1.0 cannot hold U+000B at all, even
# as a reference, so it is written as the escape _x000B_ of ECMA-376's ST_Xstring.
TEMPLATE_CONTROLS = [
    ("U+0009, a tab", "&#x9;"),
    ("U+000A, a line feed", "&#xA;"),
    ("U+000B, a vertical tab, written as the escape _x000B_", "_x000B_"),
    ("U+2028, the line separator", "&#x2028;"),
    ("U+2029, the paragraph separator", "&#x2029;"),
    ("U+007F, which Word draws as a bullet (to compare)", "&#x7F;"),
    ("no other character (to compare)", ""),
]


def list_template_controls() -> Doc:
    definitions, instances, body = "", "", ""
    for n, (label, character) in enumerate(TEMPLATE_CONTROLS, 1):
        lvl = level(0, "decimal", "[%1@]", left=720, hanging=360)
        lvl = lvl.replace('w:val="[%1@]"', f'w:val="[%1{character}]"')
        definitions += abstract_num(n - 1, f"5C3A0C3{n}", [lvl])
        instances += num(n, n - 1)
        body += para(run(f"Case {n:02d}: the label [%1] with {label} before its ]"),
                     list_item=(n, 0))
    return Doc(
        "E-list-template-controls",
        "What Word draws for a w:lvlText holding a tab, a line feed, U+000B (as _x000B_), "
        "U+2028 or U+2029 between %1 and ], one list each, beside U+007F and none",
        body,
        numbering=definitions + instances,
    )


def list_template_deeper() -> Doc:
    # #320's comment of 2026-10-15: Word ignores a level's placeholder of a deeper level
    # (MS-OI29500 2.1.283 c); does such an item still start level 0, which its template
    # shows? List B's level 1 shows only levels 0 and 1, to compare.
    numbering = (
        abstract_num(0, "5C3A0C41", [level(0, "decimal", "%1.", left=720, hanging=360),
                                     level(1, "lowerLetter", "%1.%3", left=1440, hanging=720),
                                     level(2, "lowerRoman", "%1.%2.%3", left=2160,
                                           hanging=720)])
        + abstract_num(1, "5C3A0C42", [level(0, "decimal", "%1.", left=720, hanging=360),
                                       level(1, "lowerLetter", "%1.%2", left=1440,
                                             hanging=720)])
        + num(1, 0) + num(2, 1)
    )
    items = [
        (1, 1, "list A, level 1 (%1.%3), with no item at level 0 before it"),
        (1, 0, "list A, level 0 (%1.), after it"),
        (1, 1, "list A, level 1 (%1.%3), after the item at level 0"),
        (2, 1, "list B, level 1 (%1.%2), with no item at level 0 before it"),
        (2, 0, "list B, level 0 (%1.), after it"),
    ]
    body = "".join(para(run(f"Case {n:02d}: {label}"), list_item=(num_id, ilvl))
                   for n, (num_id, ilvl, label) in enumerate(items, 1))
    return Doc(
        "E-list-template-deeper",
        "Whether an item at level 1 whose w:lvlText is %1.%3, a template that shows level 0 "
        "and the deeper level 2, starts level 0 when no item at level 0 came before it: the "
        "number of the next item at level 0, beside a level 1 of %1.%2",
        body,
        numbering=numbering,
    )


# Questions the references of 2026-10-15 left open (#298).
EAST_ASIAN_TEXT = "这是一段用来测量缩进的中文文字，它足够长，可以在这一行的末尾换到第二行。"


def paragraph_units_normal() -> Doc:
    # Question 6 (c) and (e) of the comment of 2026-10-19 19:12: Normal is 16 pt and the
    # document defaults 11 pt, so that a character of 16 pt tells Normal's size from the
    # defaults'. Each case's label is a paragraph of its own above it, so that an East Asian
    # case holds East Asian text only; that text is in SimSun (w:eastAsia), the Chinese font
    # of the corpus's generated Chinese documents, beyond the fonts of the other documents,
    # so that Word draws it in a font the document names.
    def sizes(sz: float, sz_cs: float) -> str:
        return (f'<w:sz w:val="{half_points(sz)}"/>'
                f'<w:szCs w:val="{half_points(sz_cs)}"/>')

    east_asian_font = '<w:rFonts w:eastAsia="SimSun"/>'

    indent = {"leftChars": 200}
    cases = [
        ("Normal 16 pt over document defaults of 11 pt, no other size; leftChars 200",
         None, UNIT_TEXT),
        ("East Asian text in SimSun, w:sz 11 pt and w:szCs 20 pt on its run and mark; "
         "leftChars 200", sizes(11, 20), EAST_ASIAN_TEXT),
        ("Latin text with the same sizes (to compare); leftChars 200", sizes(11, 20),
         UNIT_TEXT),
        ("East Asian text in SimSun, w:sz 20 pt and w:szCs 11 pt on its run and mark; "
         "leftChars 200", sizes(20, 11), EAST_ASIAN_TEXT),
        ("Latin text with the same sizes (to compare); leftChars 200", sizes(20, 11),
         UNIT_TEXT),
    ]
    body = ""
    for n, (label, props, sample) in enumerate(cases, 1):
        font = east_asian_font if sample == EAST_ASIAN_TEXT else ""
        body += para(run(f"Case {n:02d}: {label}:"))
        body += para(styled_run(sample, font + (props or "")), shading=GREY, ind=indent,
                     mark=props)
    return Doc(
        "E-paragraph-units-normal",
        "Which size a character unit (w:leftChars) takes when only Normal gives a size, 16 pt "
        "over document defaults of 11 pt, and in East Asian text in SimSun whose w:sz and "
        "w:szCs differ, beside Latin text of the same sizes",
        body,
        normal_props=f"<w:rPr>{size_props(16)}</w:rPr>",
    )


GRID_TYPES = ["lines", "linesAndChars", "snapToChars", "default"]


def paragraph_units_grids() -> Doc:
    # Question 7: E-paragraph-units-line-grid asks it on a grid of lines of 24 pt; here the
    # four types of grid share the pitch of 18 pt (w:linePitch 360), one section and page each.
    body, n = "", 0
    for k, grid in enumerate(GRID_TYPES):
        cases = [("beforeLines 100 beside 6 pt before", spacing(before=6, before_lines=100)),
                 ("6 pt before only (to compare)", spacing(before=6))]
        for label, space in cases:
            n += 1
            body += para(run(f"Case {n:02d}: grid {grid}, pitch 18 pt; {label}: {UNIT_TEXT}"),
                         shading=GREY, space=space)
            body += para(run("Between the cases."))
        properties = section(grid=f'<w:docGrid w:type="{grid}" w:linePitch="360"/>')
        if k < len(GRID_TYPES) - 1:
            body += para(run("End of the section."), sect=properties)
        else:
            body += para(run("End of the document."))
            last = properties
    return Doc(
        "E-paragraph-units-grids",
        "What a line unit (w:beforeLines) is on document grids of type lines, linesAndChars, "
        "snapToChars and default with a pitch of 18 pt, a section each, beside 6 pt before",
        body,
        last_section=last,
    )


def list_label_mark_style() -> Doc:
    # Question 8 (comment of 2026-10-19 21:03): E-list-label-format's case 05 shows the label
    # taking the size of the mark's character style but not its underline. Case 04's list
    # counts in letters, so that capitals show. The highlight is in E-list-label-mark-highlight.
    char_styles = [
        ("MarkRed", '<w:color w:val="FF0000"/>', "colour FF0000"),
        ("MarkBold", BOLD, "bold"),
        ("MarkItalic", ITALIC, "italic"),
        ("MarkCaps", "<w:caps/>", "capitals"),
        ("MarkStrike", "<w:strike/>", "struck through"),
        ("MarkFont", '<w:rFonts w:ascii="Times New Roman"/>', "w:rFonts w:ascii Times New Roman"),
        ("MarkUnderline", '<w:u w:val="single"/>', "single underline"),
    ]
    styles = "".join(style("character", style_id, props)
                     for style_id, props, _ in char_styles)
    styles += style("paragraph", "ParaUnderline", '<w:u w:val="single"/>', "Normal")
    cases = []
    for style_id, _, said in char_styles[:-1]:
        definition = label_level()
        if style_id == "MarkCaps":
            definition = level(0, "lowerLetter", "%1.", left=720, hanging=360)
        cases.append((f"mark style {style_id} ({said})",
                      {"mark": f'<w:rStyle w:val="{style_id}"/>'}, definition, ""))
    cases += [
        ("mark style MarkUnderline (single underline) and a double underline on the mark",
         {"mark": '<w:rStyle w:val="MarkUnderline"/><w:u w:val="double"/>'}, label_level(), ""),
        ("paragraph style ParaUnderline (single underline), mark style MarkRed",
         {"p_style": "ParaUnderline", "mark": '<w:rStyle w:val="MarkRed"/>'}, label_level(),
         ""),
        ("paragraph style ParaUnderline (single underline), no mark style",
         {"p_style": "ParaUnderline"}, label_level(), ""),
    ]
    numbering, body = label_lists(cases)
    return Doc(
        "E-list-label-mark-style",
        "Which properties of the paragraph mark's character style reach a list label: "
        "colour, bold, italic, capitals, strike and a font, one each; the style's underline "
        "with a direct one on the mark; and a paragraph style that underlines",
        body,
        numbering=numbering,
        styles=styles,
    )


def list_label_mark_highlight() -> Doc:
    # Question 8's highlight: Open XML SDK's schema leaves w:highlight out of a style's run
    # properties and reports it (as Word leaves it out of a level's, E-list-label-rstyle), so
    # a document of its own costs no other case if Word refuses it.
    cases = [
        ("mark style MarkHighlight (highlight yellow)",
         {"mark": '<w:rStyle w:val="MarkHighlight"/>'}, label_level(), ""),
        ("a highlight yellow on the mark itself (to compare)",
         {"mark": '<w:highlight w:val="yellow"/>'}, label_level(), ""),
    ]
    numbering, body = label_lists(cases)
    return Doc(
        "E-list-label-mark-highlight",
        "Whether Word opens a character style that highlights, which its schema leaves out "
        "of a style, and whether a list label takes the highlight of the paragraph mark's "
        "character style, beside a highlight on the mark itself",
        body,
        numbering=numbering,
        styles=style("character", "MarkHighlight", '<w:highlight w:val="yellow"/>'),
    )


BIG_TABLE_STYLE_WHOLE = ('<w:pPr><w:jc w:val="center"/></w:pPr>'
                         '<w:rPr><w:sz w:val="28"/><w:szCs w:val="28"/></w:rPr>')


def table_style_based_on_normal_14() -> Doc:
    # #360's question 2 (comment of 2026-10-19 15:20): in mode 14, E-table-style-size-12pt-14
    # shows Normal's 12 pt giving way to the table style's 14 pt; does a style based on Normal
    # that inherits the 12 pt, or gives it of its own, give way too?
    big = table_style("Big", [], whole=BIG_TABLE_STYLE_WHOLE)
    styles = big + style("paragraph", "BasedInherit", "", "Normal") + style(
        "paragraph", "BasedOwn", size_props(12), "Normal")
    cells = [[para(run("r1c1: Normal")), para(run("r1c2: BasedInherit"), p_style="BasedInherit")],
             [para(run("r2c1: BasedOwn"), p_style="BasedOwn"), para(run("r2c2: Normal"))]]
    body = table_case(
        1, "a table in the style Big (14 pt, centred); Normal 12 pt, left; BasedInherit "
        "inherits Normal's 12 pt, BasedOwn gives 12 pt of its own",
        styled_table("Big", cells, widths=[TEXT_W // 2] * 2),
    ) + para(run("Case 02: a paragraph after the table, in Normal"))
    return Doc(
        "E-table-style-based-on-normal-14",
        "Whether paragraph styles based on a Normal of 12 pt, justified left, give way to the "
        "14 pt and the centring of a table style as Normal does, inheriting the 12 pt or "
        "giving it of their own, in compatibility mode 14",
        body,
        styles=styles,
        normal_props=f'<w:pPr><w:jc w:val="left"/></w:pPr><w:rPr>{size_props(12)}</w:rPr>',
        mode=14,
    )


def table_style_no_defaults() -> Doc:
    # #360's question 4 (comment of 2026-10-19 18:17): a Normal equal to the size text takes
    # when the document defaults give no run properties. In Word that is 11 pt, not
    # ECMA-376's 10 pt: E-defaults-empty's reference draws its case 01 in Calibri 11, and its
    # re-saved copy, which the reference is exported from, writes w:sz 22 into the defaults.
    # So Normal is w:sz 22; a Normal that differs from the defaults is
    # E-table-style-defaults-size's question.
    body = table_case(
        1, "a table in the style Big (14 pt, centred); no run properties in the document "
        "defaults, Normal w:sz 22 (11 pt, the size Word gives text without them)",
        styled_table("Big", named_cells(2, 2), widths=[TEXT_W // 2] * 2),
    ) + para(run("Case 02: a paragraph after the table, in Normal"))
    return Doc(
        "E-table-style-no-defaults",
        "Whether a Normal style of 11 pt (w:sz 22) gives way to the 14 pt of a table style "
        "when the document defaults give no run properties, where Word gives text 11 pt "
        "(E-defaults-empty), with the setting overrideTableStyleFontSizeAndJustification on",
        body,
        styles=table_style("Big", [], whole=BIG_TABLE_STYLE_WHOLE),
        normal_props=f"<w:rPr>{size_props(11)}</w:rPr>",
        run_defaults=False,
    )


def table_style_normal_both() -> Doc:
    # #298's table-style item: a Normal justified both, which differs from what it inherits
    # (the document defaults give no justification). Justification shows only in lines that
    # are not the last of their paragraph, so every cell wraps.
    cells = [[para(run(f"r{r}c{c}: {WRAPPING}")) for c in (1, 2)] for r in (1, 2)]
    body = table_case(
        1, "a table in the style Big (14 pt, centred); document defaults 12 pt, Normal 11 pt "
        "and justified both",
        styled_table("Big", cells, widths=[TEXT_W // 2] * 2),
    ) + para(run(f"Case 02: a paragraph after the table, in Normal: {UNIT_TEXT}"))
    return Doc(
        "E-table-style-normal-both",
        "Whether a Normal style of 11 pt, justified both, overrides the 14 pt and the "
        "centring of a table style when the document defaults are 12 pt and give no "
        "justification, with the setting overrideTableStyleFontSizeAndJustification on",
        body,
        styles=table_style("Big", [], whole=BIG_TABLE_STYLE_WHOLE),
        normal_props=f'<w:pPr><w:jc w:val="both"/></w:pPr><w:rPr>{size_props(11)}</w:rPr>',
        run_default_size=12,
    )


# A character scale of 0 (#59): MS-OI29500 2.1.560 a says Word takes 1 to 600 %. The schema's
# minimum is 1 too, which Open XML SDK reports.
SCALE_SAMPLE = "Hamburgefontsiv Hamburgefontsiv"


def char_scale_zero() -> Doc:
    body = "".join(
        para(run(f"Case {n:02d}: w:w {scale}, between the bars: |")
             + styled_run(SCALE_SAMPLE, f'<w:w w:val="{scale}"/>') + run("|"))
        for n, scale in enumerate((0, 100, 1), 1)
    )
    return Doc(
        "E-char-scale-zero",
        "How wide Word sets text of a character scale (w:w) of 0, beside 100 % and 1 %, "
        "between two bars",
        body,
    )


# Paragraph values outside the schema or the range of its prose (#41), one document per row
# of the issue's table, so that a document Word refuses costs no other row. Word does not open
# a document with w:outlineLvl of -3, -2 and 25.
VALUE_TEXT = ("text long enough to run onto a third line, so that the spacing between the "
              "lines of the paragraph shows in its lines and its shading; " * 2)


def value_line_negative() -> Doc:
    # [MS-DOC]'s LSPD tells exact from at-least spacing by the sign of dyaLine; ECMA-376 types
    # w:line as ST_SignedTwipsMeasure.
    cases = [(-240, "auto"), (-480, "auto"), (-480, "exact"), (-480, "atLeast")]
    body = ""
    for n, (value, rule) in enumerate(cases, 1):
        body += para(run(f"Case {n:02d}: w:spacing w:line {value} w:lineRule {rule}: "
                         f"{VALUE_TEXT}"),
                     shading=GREY, space=f'<w:spacing w:line="{value}" w:lineRule="{rule}"/>')
        body += para(run("Between the cases."))
    return Doc(
        "E-value-line-negative",
        "How Word spaces the lines of paragraphs with a negative w:line: -240 and -480 with "
        "w:lineRule auto, and -480 with exact and atLeast",
        body,
    )


def value_ilvl_high() -> Doc:
    # E-list-level-linked-no-level has level 9 from a style; here a paragraph's own w:ilvl.
    levels = [level(k, "decimal", f"L{k}-%{k + 1}", left=720 * (k + 1), hanging=360)
              for k in range(9)]
    numbering = abstract_num(0, "5C3A0C51", levels) + num(1, 0)
    items = [(0, "level 0 (to compare)"),
             (9, "a direct w:ilvl of 9, past the last of the nine levels"),
             (12, "a direct w:ilvl of 12"),
             (8, "level 8, the last level (to compare)"),
             (0, "level 0, after the others")]
    body = "".join(para(run(f"Case {n:02d}: {label}"), list_item=(1, ilvl))
                   for n, (ilvl, label) in enumerate(items, 1))
    return Doc(
        "E-value-ilvl-high",
        "Which level and label Word gives a list item whose own w:ilvl is 9 or 12, past the "
        "last of the nine levels (each labelled L<level>-<number>), among items at levels 0 "
        "and 8",
        body,
        numbering=numbering,
    )


def value_hanging_negative() -> Doc:
    # w:hanging is ST_TwipsMeasure, which has no sign: outside the schema, which Open XML SDK
    # reports.
    cases = [("left 72 pt, w:hanging -18 pt", {"left": 1440, "hanging": -360}),
             ("left 72 pt, w:hanging 18 pt (to compare)", {"left": 1440, "hanging": 360}),
             ("left 72 pt, w:firstLine 18 pt (to compare)", {"left": 1440, "firstLine": 360})]
    body = ""
    for n, (label, indent) in enumerate(cases, 1):
        body += para(run(f"Case {n:02d}: {label}: {VALUE_TEXT}"), shading=GREY, ind=indent)
        body += para(run("Between the cases."))
    return Doc(
        "E-value-hanging-negative",
        "Where Word puts the lines of a paragraph indented 72 pt with a w:hanging of -18 pt, "
        "outside the schema, beside a hanging indent and a first-line indent of 18 pt",
        body,
    )


def value_spacing_minus_one() -> Doc:
    # w:before and w:after are ST_TwipsMeasure: -1 is outside the schema (Open XML SDK reports
    # each of the four). The style gives 24 pt before and after, so that a value read as 0 and
    # one left out differ.
    cases = [("w:before -1", '<w:spacing w:before="-1"/>'),
             ("w:after -1", '<w:spacing w:after="-1"/>'),
             ("w:before -1 and w:after -1", '<w:spacing w:before="-1" w:after="-1"/>'),
             ("w:before 0 and w:after 0 (to compare)", '<w:spacing w:before="0" w:after="0"/>'),
             ("no spacing of its own (to compare)", None)]
    body = para(run("Before the cases."))
    for n, (label, space) in enumerate(cases, 1):
        body += para(run(f"Case {n:02d}: style Spaced (24 pt before and after); {label}"),
                     p_style="Spaced", shading=GREY, space=space)
        body += para(run("Between the cases."))
    return Doc(
        "E-value-spacing-minus-one",
        "How much space Word puts before and after a paragraph whose w:before or w:after is "
        "-1, outside the schema, over a style that gives 24 pt before and after",
        body,
        styles=para_style("Spaced", '<w:spacing w:before="480" w:after="480"/>'),
    )


def value_theme_tint_short() -> Doc:
    # ST_UcharHexNumber is two hexadecimal digits: one is outside the schema, though Open XML
    # SDK does not report it. The text and fill under the theme colour are black, so that a
    # theme colour Word leaves out shows.
    def color(extra: str) -> str:
        return f'<w:color w:val="000000" w:themeColor="accent1" {extra}/>'

    def fill(extra: str) -> str:
        return (f'<w:shd w:val="clear" w:color="auto" w:fill="000000" w:themeFill="accent1" '
                f"{extra}/>")

    cases = [
        ('text in accent1 (336699), w:themeTint "4"', color('w:themeTint="4"')),
        ('text in accent1, w:themeTint "40" (to compare)', color('w:themeTint="40"')),
        ('text in accent1, w:themeShade "8"', color('w:themeShade="8"')),
        ('text in accent1, w:themeShade "80" (to compare)', color('w:themeShade="80"')),
        ('run shading in accent1, w:themeFillTint "4"', fill('w:themeFillTint="4"')),
        ('run shading in accent1, w:themeFillTint "40" (to compare)',
         fill('w:themeFillTint="40"')),
    ]
    body = "".join(para(run(f"Case {n:02d}: {label}: ") + styled_run("sample text", props))
                   for n, (label, props) in enumerate(cases, 1))
    return Doc(
        "E-value-theme-tint-short",
        "How Word colours text and run shading in a theme colour whose w:themeTint, "
        "w:themeShade or w:themeFillTint has one hexadecimal digit, outside the schema, "
        "beside two",
        body,
        theme=True,
    )


# How Word matches style ids (#40). In E-style-id-case no style's name is its id or a value
# that names it, with or without spaces, so that a match by name does not pass for one by
# id; E-style-id-missing names a name on purpose.
def id_style(kind: str, style_id: str | None, name: str, content: str) -> str:
    """A style of w:type kind with this id (None writes no w:styleId) and name, and content
    after its w:name (in the order of CT_Style)."""
    ident = "" if style_id is None else f' w:styleId="{style_id}"'
    return (f'<w:style w:type="{kind}" w:customStyle="1"{ident}>'
            f'<w:name w:val="{name}"/>{content}</w:style>')


CENTRED_BOLD = '<w:pPr><w:jc w:val="center"/></w:pPr><w:rPr><w:b/><w:bCs/></w:rPr>'
NORMAL_BASE = '<w:basedOn w:val="Normal"/>'


def style_id_case() -> Doc:
    styles = (
        id_style("paragraph", "MixedCase", "Case Test Style", NORMAL_BASE + CENTRED_BOLD)
        + id_style("paragraph", "BasedOnLower", "Italic Based Style",
                   '<w:basedOn w:val="mixedcase"/><w:rPr><w:i/><w:iCs/></w:rPr>')
        + id_style("paragraph", "LinkedPara", "Right Linked Style",
                   NORMAL_BASE + '<w:link w:val="linkedchar"/><w:pPr><w:jc w:val="right"/>'
                   "</w:pPr>")
        + id_style("character", "LinkedChar", "Underline Linked Style",
                   '<w:link w:val="linkedpara"/><w:rPr><w:u w:val="single"/></w:rPr>')
    )
    cases = [
        ('w:pStyle "mixedcase", the id MixedCase (centred, bold) in lower case', "mixedcase",
         None),
        ('w:pStyle "MIXEDCASE", the id MixedCase in capitals', "MIXEDCASE", None),
        ('w:pStyle "MixedCase", the id as written (to compare)', "MixedCase", None),
        ('w:pStyle "BasedOnLower" (italic), whose w:basedOn is "mixedcase"', "BasedOnLower",
         None),
        ('a run of w:rStyle "linkedchar", the id LinkedChar (underlined) in lower case', None,
         "linkedchar"),
        ('w:pStyle "LinkedPara" (right-aligned), whose w:link is "linkedchar"', "LinkedPara",
         None),
    ]
    body = "".join(styled_para(f"Case {n:02d}: {label}", p_style, r_style, "")
                   for n, (label, p_style, r_style) in enumerate(cases, 1))
    return Doc(
        "E-style-id-case",
        "Whether Word matches a style id without regard to case: a w:pStyle, a w:basedOn and "
        "a w:rStyle naming an id in another case, and w:link values in lower case, which the "
        "re-saved copy shows",
        body,
        styles=styles,
    )


def style_id_repeated() -> Doc:
    # Open XML SDK reports the repeated id Twice.
    styles = (
        id_style("paragraph", "Twice", "Twice first", NORMAL_BASE + CENTRED_BOLD)
        + id_style("paragraph", "Twice", "Twice second",
                   NORMAL_BASE + '<w:pPr><w:jc w:val="right"/></w:pPr>'
                   "<w:rPr><w:i/><w:iCs/></w:rPr>")
        + id_style("paragraph", "", "Empty id first",
                   NORMAL_BASE + '<w:pPr><w:spacing w:before="240"/></w:pPr>'
                   '<w:rPr><w:u w:val="single"/></w:rPr>')
        + id_style("paragraph", "", "Empty id second",
                   NORMAL_BASE + '<w:pPr><w:spacing w:before="480"/></w:pPr>'
                   "<w:rPr><w:strike/></w:rPr>")
    )
    cases = [
        ('w:pStyle "Twice": the first style of that id is centred and bold, the second '
         "right-aligned and italic", "Twice"),
        ('w:pStyle "": the first style of an empty id has 12 pt before and underlines, the '
         "second 24 pt before and strikes through", ""),
        ("no w:pStyle (Normal, to compare)", None),
    ]
    body = "".join(styled_para(f"Case {n:02d}: {label}", p_style, None, "")
                   if p_style is None else
                   f'<w:p><w:pPr><w:pStyle w:val="{p_style}"/></w:pPr>'
                   f"{run(f'Case {n:02d}: {label}')}</w:p>"
                   for n, (label, p_style) in enumerate(cases, 1))
    return Doc(
        "E-style-id-repeated",
        "Which style Word gives a paragraph naming a style id that two styles have, and one "
        "naming the empty id, which two styles have too",
        body,
        styles=styles,
    )


def style_id_missing() -> Doc:
    styles = id_style("paragraph", None, "No Id Style", NORMAL_BASE + CENTRED_BOLD)
    cases = [
        ('w:pStyle "NoIdStyle", the name of the style without an id (centred, bold) without '
         "its spaces", "NoIdStyle"),
        ('w:pStyle "No Id Style", its name as written', "No Id Style"),
        ("no w:pStyle (Normal, to compare)", None),
    ]
    body = "".join(styled_para(f"Case {n:02d}: {label}", p_style, None, "")
                   for n, (label, p_style) in enumerate(cases, 1))
    return Doc(
        "E-style-id-missing",
        "What Word does with a paragraph style that has no w:styleId: whether a paragraph "
        "naming its name, with or without the spaces, takes it",
        body,
        styles=styles,
    )


def style_type_unknown() -> Doc:
    # ST_StyleType has paragraph, character, table and numbering: outside the schema, which
    # Open XML SDK reports.
    styles = id_style("unknown", "UnknownType", "Unknown Type", CENTRED_BOLD)
    cases = [
        ('a paragraph of w:pStyle "UnknownType", a style of w:type "unknown" (centred, bold)',
         "UnknownType", None),
        ('a run of w:rStyle "UnknownType" in Normal', None, "UnknownType"),
        ("no style (Normal, to compare)", None, None),
    ]
    body = "".join(styled_para(f"Case {n:02d}: {label}", p_style, r_style, "")
                   for n, (label, p_style, r_style) in enumerate(cases, 1))
    return Doc(
        "E-style-type-unknown",
        "What Word does with a style whose w:type is none of ST_StyleType's: whether a "
        "paragraph or a run naming it takes its centring and bold",
        body,
        styles=styles,
    )


def color_hash() -> Doc:
    # #37: ST_HexColor is six hexadecimal digits or auto, so #RRGGBB is outside the schema;
    # Open XML SDK reports each of the four.
    cases = [
        ('w:color "#FF0000" on the text', '<w:color w:val="#FF0000"/>', None),
        ('w:color "FF0000" (to compare)', '<w:color w:val="FF0000"/>', None),
        ('w:u single, w:color "#FF0000", on black text', '<w:u w:val="single" w:color="#FF0000"/>',
         None),
        ('run shading w:shd w:fill "#808080"',
         '<w:shd w:val="clear" w:color="auto" w:fill="#808080"/>', None),
        ('paragraph shading w:shd w:fill "#BFBFBF"', "", "#BFBFBF"),
    ]
    body = "".join(para(run(f"Case {n:02d}: {label}: ") + styled_run("sample text", props),
                        shading=shading)
                   for n, (label, props, shading) in enumerate(cases, 1))
    return Doc(
        "E-color-hash",
        "What Word does with colours written as #RRGGBB, outside the schema, in w:color, "
        "w:u w:color and the w:fill of run and paragraph shading",
        body,
    )


# Whitespace around values (#243). Word opens no document with a line feed before the number of
# wp:posOffset, nor one with a line feed before and after the values of wp:align ([MS-OI29500]
# 2.1.1 a: Office accepts only atomic content with its white space already normalised).
def whitespace_compat() -> Doc:
    # #243's comment of 2026-10-19: w:compatSetting's w:val is ST_String, which keeps the
    # whitespace, so [MS-OI29500] 2.1.1 a does not say Word refuses it; Open XML SDK reports
    # compatibilityMode, which it expects to be 11, 12, 14 or 15. Each setting is written
    # " 15 " or " 1 ". The re-saved copy shows what Word made of each; the cases
    # show the mode (E-tab-hanging-noindenttab: Word drops the flag in mode 15 and applies it
    # in mode 14), enableOpenTypeFeatures (E-opentype-*) and
    # overrideTableStyleFontSizeAndJustification (E-table-style-defaults-size).
    written = "".join(
        f'<w:compatSetting w:name="{name}" w:uri="{WORD_URI}" w:val=" {value} "/>'
        for name, value in [("compatibilityMode", 15), *((s, 1) for s in MODE_15_SETTINGS)]
    )
    numbering = (abstract_num(0, "5C3A0C61", [level(0, "decimal", "%1.", left=1000,
                                                     hanging=1000, suffix="tab")])
                 + num(1, 0))
    body = para(run("Case 01: list label with a tab suffix, level indent left 50 pt, hanging "
                    "50 pt; the flag doNotUseIndentAsNumberingTabStop. The text after the tab "
                    "shows where the tab ended, and the wrapped second line shows where the "
                    "hanging indent puts the following lines."), list_item=(1, 0))
    body += para(run("Case 02: standard ligatures (w14:ligatures) in Calibri 11 pt:"))
    body += para(f"<w:r><w:rPr>{LIGATURES}</w:rPr>{text(OPEN_TYPE_TEXT)}</w:r>")
    body += table_case(
        3, "a table in the style Big (14 pt, centred); document defaults 12 pt and "
        "right-aligned, Normal 11 pt and left-aligned",
        styled_table("Big", named_cells(2, 2), widths=[TEXT_W // 2] * 2),
    )
    return Doc(
        "E-whitespace-compat",
        "How Word reads w:compatSetting values with a space before and after them: "
        "compatibilityMode \" 15 \" and the four settings of mode 15 \" 1 \", shown by a list "
        "tab with doNotUseIndentAsNumberingTabStop, ligatures and a table style's size",
        body,
        compat_flags=("doNotUseIndentAsNumberingTabStop",),
        numbering=numbering,
        styles=table_style("Big", [], whole=BIG_TABLE_STYLE_WHOLE),
        normal_props=f'<w:pPr><w:jc w:val="left"/></w:pPr><w:rPr>{size_props(11)}</w:rPr>',
        run_default_size=12,
        paragraph_defaults_extra='<w:jc w:val="right"/>',
        compat_settings_written=written,
    )


# Tab leaders in a font whose character map has no U+005F (#356): Officewright Test Symbol
# maps only the codes U+F020 to U+F0FF (U+F05F is its underscore), as a symbol font does.
NO_UNDERSCORE_LEADERS = [
    ("underscore", SYMBOL_FONT, ""),
    ("heavy", SYMBOL_FONT, ""),
    ("dot", SYMBOL_FONT, " (to compare)"),
    ("hyphen", SYMBOL_FONT, " (to compare)"),
    ("middleDot", SYMBOL_FONT, " (to compare)"),
    ("underscore", "Calibri", " (to compare)"),
    ("heavy", "Calibri", " (to compare)"),
]


def tab_leader_no_underscore() -> Doc:
    body = ""
    for n, (leader, font, compare) in enumerate(NO_UNDERSCORE_LEADERS, 1):
        fonts = f'<w:rFonts w:ascii="{font}" w:hAnsi="{font}" w:eastAsia="{font}" w:cs="{font}"/>'
        body += para(run(f"Case {n:02d}: {leader} leader to a left stop at 216 pt, the tab "
                         f"in {font}{compare}:"))
        body += para(tab_run(fonts) + styled_run("x", ""), tabs=[("left", 4320, leader)])
    return Doc(
        "E-tab-leader-no-underscore",
        "How Word draws underscore and heavy tab leaders when the tab is in Officewright "
        "Test Symbol, whose character map has no U+005F (only the symbol code F05F), beside "
        "dot, hyphen and middle dot leaders in it, and underscore and heavy leaders in Calibri",
        body,
    )


# The theme font languages whose primary language names no script of the theme (#358): each
# document gives all three slots of w:themeFontLang one language, and the theme a font of
# its own to each of these scripts, so the font of each case names the script Word took.
# The theme's East Asian font is empty, so a slot whose script Word does not take may fall
# back to a font of Word's choice: no script's font is one Word commonly falls back to (Times
# New Roman, Arial, Courier New, Calibri, Segoe UI). Constantia, Consolas, Trebuchet MS and
# the theme's own fonts (Verdana, Tahoma) are Windows fonts beyond the ones the other
# documents use, since the question is which font Word takes; each has Greek and Cyrillic.
THEME_LANG_SCRIPTS = (("Mymr", "Constantia"), ("Java", "Cambria"), ("Nkoo", "Consolas"),
                      ("Olck", "Trebuchet MS"), ("Tfng", "Noto Sans"))
THEME_LANGUAGES = [("my", "my-MM", "Burmese"), ("jv", "jv-ID", "Javanese"),
                   ("nqo", "nqo", "N'Ko"), ("sat", "sat", "Santali"),
                   ("zgh", "zgh-Tfng", "Standard Moroccan Tamazight in Tifinagh")]
THEME_LANG_LATIN = "Hamburgefontsiv"
THEME_LANG_GREEK_CYRILLIC = "Ελληνικά Кириллица"


def theme_font_lang(short: str, tag: str, language: str) -> Doc:
    def sample(fonts: str, toggles: str, value: str) -> str:
        return styled_run(value, f"<w:rFonts {fonts}/>{toggles}")

    slots = [
        ("Latin text in minorHAnsi, the theme's Latin font Verdana or a script's",
         'w:asciiTheme="minorHAnsi" w:hAnsiTheme="minorHAnsi"', "", THEME_LANG_LATIN),
        ("Greek and Cyrillic with w:hint eastAsia in minorEastAsia (empty) or a script's",
         'w:eastAsiaTheme="minorEastAsia" w:hint="eastAsia"', "", THEME_LANG_GREEK_CYRILLIC),
        ("Latin text with w:cs in minorBidi, the theme's complex script font Tahoma or a "
         "script's", 'w:cstheme="minorBidi"', "<w:cs/>", THEME_LANG_LATIN),
    ]
    # Cases 04 to 06 give the runs the language too, in case Word takes a run's language
    # rather than w:themeFontLang (w:lang goes after w:cs, in the schema's order).
    language_of_run = f'<w:lang w:val="{tag}" w:eastAsia="{tag}" w:bidi="{tag}"/>'
    cases = [(label, sample(fonts, toggles, value)) for label, fonts, toggles, value in slots]
    cases += [(f"case 0{k}'s text with w:lang {tag} on the run",
               sample(fonts, toggles + language_of_run, value))
              for k, (_, fonts, toggles, value) in enumerate(slots, 1)]
    body = "".join(para(run(f"Case {n:02d}: {label}:")) + para(content)
                   for n, (label, content) in enumerate(cases, 1))
    fonts = ", ".join(f"{script} {typeface}" for script, typeface in THEME_LANG_SCRIPTS)
    return Doc(
        f"E-theme-font-lang-{short}",
        f"Which theme font Word takes in the theme's Latin, East Asian and complex script "
        f"slots when w:themeFontLang gives {tag} ({language}) for all three, with a theme whose "
        f"minor "
        f"fonts are Verdana, none and Tahoma and which gives {fonts}; also with the runs in "
        f"{tag}",
        body,
        theme=True,
        theme_scripts=THEME_LANG_SCRIPTS,
        theme_font_lang=(tag, tag, tag),
    )


# Batch 14, part D. How far Word drops a subscript (#586, item 1). The layout drops one by
# as much as the font's descent at the size its formatting gives exceeds its descent at the
# size it is drawn at; in Calibri and Liberation Sans a fixed fraction of the size fits
# Word's drops as well, and Noto Sans's OS/2 ySubscriptYOffset predicts a third drop. The
# subscript fonts of tests/fonts-word/test-descent and tests/fonts-word/test-subscript are
# the TrueType Noto Sans (tests/fonts-word/noto-truetype, the build Word has installed for
# E-line-fonts-truetype) with only its descent 0.3 em deeper (hhea, sTypoDescender and
# usWinDescent), and with only its ySubscriptYOffset 0.3 em instead of 0.075 em: beside Noto
# Sans's own drops, a rule that reads the descent drops the first font's subscripts further,
# one that reads the subscript offset the second's, and a fixed fraction neither.
# scripts/make-subscript-fonts.py gives what each rule predicts at these sizes. Every case
# is one line: its label, then Base at its size and 456 as a subscript, both in its font in
# all four slots.
# The sizes are those of E-subscript-drop (SUBSCRIPT_DROP_SIZES), #586 item 1.
SUBSCRIPT_DERIVED_FONTS = ("Noto Sans", "Officewright Test Descent", "Officewright Test Subscript")


def subscript_drop_derived() -> Doc:
    body, n = "", 0
    for size in SUBSCRIPT_DROP_SIZES:
        for font in SUBSCRIPT_DERIVED_FONTS:
            n += 1
            props = font_props(font, size)
            body += labelled(n, f"{font} {size} pt", styled_run("Base", props),
                             styled_run("456", props + SUBSCRIPT))
    intro = para(run("In each case, Base at the size its label names and 456 as a subscript, "
                     "both in the font its label names in all four slots."))
    return Doc(
        "E-subscript-drop-derived",
        "How far Word drops a subscript in Officewright Test Descent, the TrueType Noto Sans "
        "with a descent 0.3 em deeper, and in Officewright Test Subscript, the same with an "
        "OS/2 ySubscriptYOffset of 0.3 em, beside Noto Sans itself, at 12 pt, every point "
        "from 20 to 48 pt and 72 pt",
        intro + body + para(run("End of the document.")),
    )


# Batch 14, part E. A font the document embeds (#145): text in a font Word does not have
# installed, which Word can draw only from the document's own copy (ECMA-376 Part 1, §17.8).
# The font is Liberation Mono Regular of tests/fonts, under the SIL Open Font License 1.1, so
# the document brings no new third-party file into the repository, and corpus-import.py lets
# a re-saved copy embed only the OFL test fonts THIRD-PARTY-NOTICES.md names. Word's render
# shows the embedded font only where Liberation Mono is not installed: make-reference.ps1 then
# lists it among the fonts Word does not have (fonts_missing of its record).


@dataclass(frozen=True)
class EmbeddedFont:
    """A font file a document embeds: the w:font it belongs to (name), the element that
    embeds it (face, a key of FONT_FACES), the w:fontKey it is obfuscated with, and the file,
    relative to the repository, with its license."""

    name: str
    face: str
    key: str
    path: str
    license: str

    def data(self) -> bytes:
        return (ROOT / self.path).read_bytes()


# The elements of a w:font that embed its faces, in the order of CT_Font, and the faces.
FONT_FACES = {"embedRegular": "Regular", "embedBold": "Bold", "embedItalic": "Italic",
              "embedBoldItalic": "Bold Italic"}
OBFUSCATED_FONT = "application/vnd.openxmlformats-officedocument.obfuscatedFont"
# ST_Guid, the type of w:fontKey.
GUID = re.compile(r"\{[0-9A-F]{8}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{4}-[0-9A-F]{12}\}")


def font_key(key: str) -> bytes:
    """The 16 bytes of a w:fontKey: the pairs of hexadecimal digits of the GUID, read from
    the last to the first (§17.8.1)."""
    if not GUID.fullmatch(key):
        raise ValueError(f"{key} is not a GUID as ST_Guid writes one")
    return bytes.fromhex(key[1:-1].replace("-", ""))[::-1]


def obfuscated(data: bytes, key: str) -> bytes:
    """A font as a document embeds it (§17.8.1): its first 32 bytes XORed with the 16 bytes
    of the key, twice over, and the rest as it is."""
    k = font_key(key)
    return bytes(b ^ k[i % 16] for i, b in enumerate(data[:32])) + data[32:]


def font_part(n: int) -> str:
    """The name of the nth embedded font's part under word/, as Word names it."""
    return f"fonts/font{n}.odttf"


EMBEDDED_MONO = EmbeddedFont(
    "Liberation Mono",
    "embedRegular",
    # A fixed key, so that the bytes do not depend on the run; any GUID would do.
    "{8A2F6C41-3B7D-4E95-A0C8-5D1F92E64B37}",
    "tests/fonts/liberation/LiberationMono-Regular.ttf",
    "SIL Open Font License 1.1",
)
EMBEDDED_WRAPPING = (
    "Every character of this paragraph is drawn from the copy of Liberation Mono that the "
    "document embeds, a monospaced face whose characters all advance 1229 of its 2048 units, "
    "so the place where each of its lines ends shows the widths Word gives the embedded font."
)
EMBEDDED_CYRILLIC = "Съешь же ещё этих мягких французских булок, да выпей же чаю."
EMBEDDED_GREEK = "Ξεσκεπάζω την ψυχοφθόρα βδελυγμία."


def embedded_font() -> Doc:
    font = EMBEDDED_MONO.name
    fonts = " ".join(f'w:{slot}="{attr(font)}"' for slot in ("ascii", "hAnsi", "eastAsia", "cs"))

    def label(n: int, value: str) -> str:
        return para(run(f"Case {n:02d}: {font} {value}", font, 11), keep_next=True,
                    space=spacing(before=12))

    body = ""
    for n, (size, fill) in enumerate(((11, GREY), (12, DARK_GREY)), 1):
        values = [f"{font} {size} pt, line {k:02d}: Hamburgefonts gjpqy" for k in range(1, 11)]
        body += label(n, f"{size} pt, single spacing, ten lines, shaded")
        body += para(lines(values, font, size), shading=fill)
    body += label(3, "11 pt, a paragraph that wraps") + para(run(EMBEDDED_WRAPPING, font, 11))
    body += label(4, "11 pt, a Cyrillic line and a Greek line")
    body += para(lines([EMBEDDED_CYRILLIC, EMBEDDED_GREEK], font, 11))
    return Doc(
        "E-embedded-font",
        f"Whether Word draws text in a font it does not have installed from the copy the "
        f"document embeds (ECMA-376 §17.8): {font} Regular as word/fonts/font1.odttf, "
        "obfuscated with a fixed w:fontKey (§17.8.1), with w:embedTrueTypeFonts and without "
        "w:saveSubsetFonts, so that a re-saved copy keeps the whole font; every run, style, "
        f"default and theme font in {font}: ten lines at 11 pt and at 12 pt, a paragraph that "
        "wraps, a line of Cyrillic and one of Greek",
        body + para(run("End of the document.", font, 11)),
        run_default_fonts=fonts,
        theme=True,
        theme_font=font,
        embedded_fonts=(EMBEDDED_MONO,),
    )


# Batch 14, part F: where Word draws an inline VML text box that is not on its paragraph's
# first line, and one in a paragraph whose space before is dropped at the top of a page
# (#521's comment of 2026-12-14). In E-textbox-vml-inline Word draws such a box from the top
# of its paragraph, above the space before, while the line keeps that space; neither case
# here is in that document. The boxes are 216 x 54 pt, so that every case fits on a page.
INLINE_VML_BOX = "width:216pt;height:54pt"


def textbox_vml_inline_second_line() -> Doc:
    box_text = para(run("Box text"))
    # Case 03's words fill its first line in Calibri 11 pt, so that the box is on the second
    # line with words before it (the tests measure them).
    words = " ".join(f"word{n:02d}" for n in range(1, 14))
    cases = [
        ("an inline VML text box on the second line, after a line break, in a paragraph with "
         "12 pt space before", 12,
         run("Case 01, the first line.") + line_break_run() + run("Case 01 ")
         + vml_box("t1", INLINE_VML_BOX, box_text, first=True) + run(" after the box.")),
        ("the same inline VML text box on the second line, after a line break, in a "
         "paragraph with 0 pt space before (to compare)", 0,
         run("Case 02, the first line.") + line_break_run() + run("Case 02 ")
         + vml_box("t2", INLINE_VML_BOX, box_text) + run(" after the box.")),
        ("an inline VML text box on the second line, after words that fill the first line, "
         "in a paragraph with 12 pt space before", 12,
         run(f"Case 03 {words} ") + vml_box("t3", INLINE_VML_BOX, box_text)
         + run(" after the box.")),
        ("an inline DrawingML text box of 216 x 54 pt on the second line, after a line break, "
         "in a paragraph with 12 pt space before (to compare)", 12,
         run("Case 04, the first line.") + line_break_run() + run("Case 04 ")
         + inline_box(1, 216, 54, box_text) + run(" after the box.")),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), keep_next=True)
        + para(content, space=spacing(before=before), keep_lines=True, keep_next=True)
        + para(run(f"The paragraph after case {n:02d}."), space=spacing(after=12))
        for n, (label, before, content) in enumerate(cases, 1)
    )
    return Doc(
        "E-textbox-vml-inline-second-line",
        "Where Word puts an inline VML text box of 216 x 54 pt on the second line of its "
        "paragraph, after a line break with 12 and 0 pt space before and after words that fill "
        "the first line with 12 pt before, beside an inline DrawingML text box on the second "
        "line with 12 pt before; text before and after each box on its line, a paragraph "
        "after it",
        body + para(run("End of the document.")),
    )


def textbox_vml_inline_page_top() -> Doc:
    box_text = para(run("Box text"))

    def case(n: int, box: str, **props) -> str:
        # The box on the paragraph's first line, with the paragraph's 12 pt space before;
        # the case's label is in the paragraph after it, so that this one starts the page.
        return para(run(f"Case {n:02d} ") + box + run(" after the box."),
                    space=spacing(before=12), keep_lines=True, keep_next=True, **props)

    def after(n: int, label: str, **props) -> str:
        return para(run(f"The paragraph after case {n:02d}: {label}."),
                    space=spacing(after=12), **props)

    def vml(n: int) -> str:
        return vml_box(f"t{n}", INLINE_VML_BOX, box_text, first=n == 1)

    # 33 lines of 20 pt leave 38 pt of the 698 pt body: case 04's line, 54 pt tall with its
    # box, cannot fit under them and flows to the next page.
    filler = [f"Filler line {n}" for n in range(1, 34)]
    body = (
        case(1, vml(1))
        + after(1, "the first paragraph of the document, an inline VML text box (its space "
                   "before kept)")
        + para(page_break_run())
        + case(2, vml(2))
        + after(2, "after a paragraph that holds only a page break, an inline VML text box")
        + case(3, vml(3), page_break_before=True)
        + after(3, "with page break before (w:pageBreakBefore), an inline VML text box")
        + para(page_break_run())
        + para(lines(filler), widow_control=False, space=spacing(line=("exact", 20)))
        + case(4, vml(4))
        + after(4, "flowed to a new page under 33 lines of 20 pt, an inline VML text box; "
                   "the last paragraph of section 1", sect=sect_pr())
        + case(5, vml(5))
        + after(5, "the first paragraph of section 2, which starts on a new page, an inline "
                   "VML text box (its space before kept in mode 15)")
        + para(page_break_run())
        + case(6, inline_box(1, 216, 54, box_text))
        + after(6, "after a paragraph that holds only a page break, an inline DrawingML text "
                   "box of 216 x 54 pt (to compare)")
    )
    return Doc(
        "E-textbox-vml-inline-page-top",
        "Where Word puts an inline VML text box of 216 x 54 pt on the first line of a paragraph "
        "with 12 pt space before that starts a page: the document's first paragraph, after a "
        "paragraph that holds only a page break, with page break before, flowed to a new page, "
        "the first paragraph of a section on a new page, and an inline DrawingML text box "
        "after a page break to compare; text before and after each box on its line",
        body + para(run("End of the document.")),
    )


# Batch 15. Where Word draws an inline VML text box in a paragraph with space before, in the
# places #650 asks about. In the body Word draws the box from its paragraph's top, above the
# space before (E-textbox-vml-inline); on a later line and at the top of a page it does not
# (E-textbox-vml-inline-second-line, -page-top). These ask the same of a box in a table
# cell and inside a link. No case puts one inside a text box: Word opens no document with a
# text box in a text box ([MS-OI29500] 2.1.1779 a, #650). The boxes are those of batch 14
# (INLINE_VML_BOX).
def textbox_vml_inline_contexts() -> Doc:
    box_text = para(run("Box text"))

    def holder(n: int, before: float, box: str) -> str:
        return para(run(f"Case {n:02d} ") + box + run(" after the box."),
                    space=spacing(before=before), keep_lines=True)

    def linked(n: int, box: str) -> str:
        # The whole line in a link to a bookmark on the last page, so that the link's
        # annotation shows the area Word gives a line with a raised box.
        return para(f'<w:hyperlink w:anchor="Target_{n:02d}" w:history="1">'
                    + run(f"Case {n:02d} ") + box + run(" after the box.") + "</w:hyperlink>",
                    space=spacing(before=12), keep_lines=True)

    def vml(n: int) -> str:
        return vml_box(f"t{n}", INLINE_VML_BOX, box_text, first=n == 1)

    cases = [
        ("an inline VML text box in the body, in a paragraph with 12 pt space before (to "
         "compare)", holder(1, 12, vml(1))),
        ("an inline VML text box in a one-cell table, in the cell's paragraph with 12 pt space "
         "before", table([holder(2, 12, vml(2))], [TEXT_W])),
        ("the same inline VML text box in a one-cell table, with 0 pt space before (to "
         "compare)",
         table([holder(3, 0, vml(3))], [TEXT_W])),
        ("an inline VML text box inside a link with the words around it, in a paragraph with "
         "12 pt space before", linked(4, vml(4))),
        ("an inline DrawingML text box of 216 x 54 pt inside a link with the words around it, "
         "in a paragraph with 12 pt space before (to compare)",
         linked(5, inline_box(1, 216, 54, box_text))),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), keep_next=True) + content
        + para(run(f"The paragraph after case {n:02d}."), space=spacing(after=12))
        for n, (label, content) in enumerate(cases, 1)
    )
    targets = (para(bookmark(0, "Target_04") + run("Target of case 04's link."),
                    page_break_before=True)
               + para(bookmark(1, "Target_05") + run("Target of case 05's link.")))
    return Doc(
        "E-textbox-vml-inline-contexts",
        "Where Word puts an inline VML text box of 216 x 54 pt in a paragraph with 12 pt space "
        "before: in the body, in a one-cell table (and with 0 pt before), and inside a link "
        "with the words around it, beside an inline DrawingML text box in a link; the links "
        "go to bookmarks on the last page",
        body + targets + para(run("End of the document.")),
    )


# A paragraph whose first line would go below a floating picture that reaches past the
# bottom of the page (#659, for #655). On a Letter page with 1 inch margins (a column of
# 468 pt and a body of 648 pt), each case on a page of its own: the picture at the left
# margin, wrapped top and bottom with no distances, anchored at the start of a paragraph of
# 20 sentences, which starts with the case's label.
PAST_PAGE_SENTENCES = 20


def past_page_case(n: int, label: str, size: tuple[float, float], wrap: str,
                   down: tuple[str, float], before: bool) -> str:
    """The case's paragraph, its picture and its label first, then 20 sentences; before it,
    on the same page, a paragraph of one line when before is set."""
    first = (para(run(f"The paragraph before case {n:02d}, one line."), page_break_before=n > 1)
             if before else "")
    picture = wrapped_picture(n, ("margin", 0), wrap, down=down, size=size,
                              dist=(0, 0, 0, 0))
    return first + para(
        picture + run(f"Case {n:02d}: {label}. " + wrap_text(n, PAST_PAGE_SENTENCES)),
        page_break_before=n > 1 and not before,
    )


def wrap_past_page() -> Doc:
    column = (LETTER[0] - 2 * MARGIN) / 20
    body_height = (LETTER[1] - 2 * MARGIN) / 20
    tall = (108, 800)
    cases = [
        ("a picture of 108 x 800 pt at the left margin, 10 pt below the top of its paragraph "
         "(from paragraph), wrapped top and bottom, no distances, reaching past the page's "
         "bottom; the paragraph first on its page", tall, TOP_AND_BOTTOM, 10, False),
        ("the same picture of 108 x 800 pt, 10 pt below the top of its paragraph, wrapped top "
         "and bottom; the paragraph after a paragraph of one line on the same page", tall,
         TOP_AND_BOTTOM, 10, True),
        (f"a picture as wide as the column, {column:g} x 800 pt, 10 pt below the top of its "
         "paragraph, wrapped square on both sides, no distances, so that no line has room "
         "beside it; the paragraph first on its page", (column, 800), wrap_square(), 10,
         False),
        (f"a picture of 108 x {body_height + 10:g} pt, the body's height and 10 pt, 10 pt below "
         "the top of its paragraph, wrapped top and bottom, ending 20 pt into the bottom "
         "margin, so that the first line would go below it into the margin; the paragraph "
         "first on its page", (108, body_height + 10), TOP_AND_BOTTOM, 10, False),
        ("the picture of 108 x 800 pt placed from the page's top edge (from page, offset 0), "
         "wrapped top and bottom, reaching 8 pt past the page's bottom; the paragraph second "
         "on its page, after a paragraph of one line", tall, TOP_AND_BOTTOM, "page", True),
    ]
    body = "".join(
        past_page_case(n, label, size, wrap,
                       ("page", 0) if down == "page" else ("paragraph", down), before)
        for n, (label, size, wrap, down, before) in enumerate(cases, 1)
    )
    return Doc(
        "E-wrap-past-page",
        "Where Word puts the first lines of a paragraph that would go below a floating picture "
        "reaching past the page's bottom, on a Letter page, each case on a page of its own: a "
        "picture of 108 x 800 pt at the left margin, 10 pt below the top of its paragraph, "
        "wrapped top and bottom, with the paragraph first on its page and after a paragraph of "
        "one line; a picture as wide as the column wrapped square on both sides; a picture "
        "ending 20 pt into the bottom margin; and a picture placed from the page's top, with "
        "the paragraph second on its page",
        body + para(run("End of the document.")),
        media=(WRAP_PICTURE,),
        last_section=section(size=LETTER),
    )


# Lines in parts beside floating pictures (#662, for #511): how Word fills a line that a
# picture wrapped square on both sides cuts into parts. Each picture is 60 x 160 pt, placed
# from the left margin and from its paragraph's top, with no distances; each case's label is
# kept with the paragraph after it, which starts with the case's pictures and holds text long
# enough to run beside them and on below them; two cases to a page.
PART_SIZE = (60, 160)
PART_SENTENCES = 36
# The inline picture of the narrow side's cases: 50 x 10 pt, a darker grey than the floating
# pictures (WRAP_PICTURE).
PART_INLINE = ("image2.png", grey_png(100, 20, 96))
# A word of about 24 pt in Calibri 11 pt, and one of about 29 pt.
PART_WORD = "Front"
PART_LIST_WORD = "Opens"


def part_picture(n: int, across: float | str) -> str:
    """A picture of PART_SIZE across pt from the left margin (or aligned so), wrapped square on
    both sides at the top of its paragraph, with no distances; n is its docPr id."""
    return wrapped_picture(n, ("margin", across), wrap_square(), size=PART_SIZE,
                           dist=(0, 0, 0, 0))


def part_text(case: int, first: int = 1, count: int = PART_SENTENCES) -> str:
    return " ".join(f"Text {k:02d} of case {case:02d} wraps around the object."
                    for k in range(first, first + count))


def part_cases(cases: list[tuple[str, str]]) -> str:
    """Each case's label, kept with the paragraphs after it (given whole); two cases to a
    page."""
    return "".join(
        para(run(f"Case {n:02d}: {label}"), space=spacing(before=12), keep_next=True,
             page_break_before=n > 1 and n % 2 == 1)
        + paragraphs
        for n, (label, paragraphs) in enumerate(cases, 1)
    )


def wrap_parts() -> Doc:
    after = spacing(after=12)

    def inline(n: int) -> str:
        return picture_run(inline_drawing(200 + n, 50, 10,
                                          drawing_picture(PART_INLINE[0], 50, 10)))

    narrow = [
        (f"the picture {side} pt from the left margin, so that the left side is {side} pt; the "
         f"paragraph starts with the word \"{PART_WORD}\" (24.2 pt), then an inline picture of "
         "50 x 10 pt, then text", side)
        for side in (20, 30, 40, 60)
    ]
    cases = [
        (label, para(part_picture(n, side) + run(f"{PART_WORD} ") + inline(n)
                     + run(" " + part_text(n)), space=after))
        for n, (label, side) in enumerate(narrow, 1)
    ]
    cases.append((
        "two pictures, 120 and 260 pt from the left margin, 80 pt apart, so that a line has "
        "three parts, of 120, 80 and 131.3 pt",
        para(part_picture(5, 120) + part_picture(105, 260) + run(part_text(5)), space=after)))
    for n, (jc, name) in ((6, ("both", "justified (w:jc both)")),
                          (7, ("center", "centred (w:jc center)"))):
        cases.append((
            f"{name}, the picture 180 pt from the left margin: parts of 180 and 211.3 pt; the "
            "paragraph's 7 sentences end on a line beside the picture with words in both of "
            "its parts (by Calibri's advances), and the next paragraph, aligned the same, runs "
            "on beside the picture and below it",
            para(part_picture(n, 180) + run(part_text(n, 1, 7)), jc=jc)
            + para(run(part_text(n, 8, PART_SENTENCES - 7)), jc=jc, space=after)))
    cases.append((
        "text of 10 pt with a run of 20 pt in the left part of its first line, the picture "
        "200 pt from the left margin: parts of 200 and 191.3 pt",
        para(part_picture(8, 200) + run("Case 08 starts ", size=10) + run("Large", size=20)
             + run(" " + part_text(8), size=10), space=after, mark=size_props(10))))
    cases.append((
        "a first-line indent of 36 pt, the picture 120 pt from the left margin: the first "
        "line's first part from 36 to 120 pt",
        para(part_picture(9, 120) + run(part_text(9)), ind={"firstLine": 720}, space=after)))
    cases.append((
        "a numbered list paragraph, its label 18 pt and its text 36 pt from the margin "
        "(w:ind left 720, hanging 360, a tab after the label), the picture 120 pt from the "
        "left margin",
        para(part_picture(10, 120) + run(part_text(10)), list_item=(1, 0), space=after)))
    for n, side, room in ((11, 20, "room for the label and its tab but no word"),
                          (12, 40, "of which the 22 pt past the text's indent are less than "
                                   f"\"{PART_LIST_WORD}\"")):
        cases.append((
            "a numbered list paragraph, its label at the margin and its text 18 pt from it "
            f"(w:ind left 360, hanging 360), the picture {side} pt from the left margin: a "
            f"first part of {side} pt, {room}; the text starts with the word "
            f"\"{PART_LIST_WORD}\" (28.6 pt)",
            para(part_picture(n, side) + run(f"{PART_LIST_WORD} " + part_text(n)),
                 list_item=(n - 9, 0), space=after)))
    numbering = (
        abstract_num(1, "1A2B3C21", [level(0, "decimal", "%1.", left=720, hanging=360)])
        + abstract_num(2, "1A2B3C22", [level(0, "decimal", "%1.", left=360, hanging=360)])
        + abstract_num(3, "1A2B3C23", [level(0, "decimal", "%1.", left=360, hanging=360)])
        + num(1, 1) + num(2, 2) + num(3, 3)
    )
    return Doc(
        "E-wrap-parts",
        "How Word fills the parts of the lines beside floating pictures of 60 x 160 pt wrapped "
        "square on both sides with no distances: a narrow left side of 20, 30, 40 and 60 pt "
        "before a word of about 24 pt and an inline picture, two pictures that make three "
        "parts, justified and centred parts and the paragraph's last line beside the picture, "
        "a run of 20 pt among text of 10 pt, a first-line indent and a list label in the first "
        "part, and a list label in a first part of 20 and 40 pt",
        part_cases(cases) + para(run("End of the document.")),
        numbering=numbering,
        media=(WRAP_PICTURE, PART_INLINE),
    )


# The words before the tab of cases 02 and 03 of E-wrap-parts-tab: in Calibri 11 pt the
# first fill the left part of 195.65 pt beside the centred picture, and the last does not
# fit there.
PART_TAB_WORDS = 4


def wrap_parts_tab(mode: int) -> Doc:
    after = spacing(after=12)
    stop = [("left", twips(120))]

    def right_part(n: int) -> str:
        words = " ".join(f"word{k:02d}" for k in range(1, PART_TAB_WORDS + 2))
        return run(f"Case {n:02d} {words}") + tab_run() + run("after the tab " + part_text(n))

    cases = [
        ("a tab stop at 120 pt, the picture centred between the margins: parts of 195.65 pt "
         "on each side; the tab in the first line's left part, after \"Case 01\"",
         para(part_picture(1, "center") + run("Case 01") + tab_run()
              + run("after the tab " + part_text(1)), tabs=stop, space=after)),
        ("a tab stop at 120 pt, the picture centred between the margins: the tab in the first "
         f"line's right part, after {PART_TAB_WORDS + 2} words that fill the left part and one "
         "word in the right part, which starts at 255.65 pt, past the stop",
         para(part_picture(2, "center") + right_part(2), tabs=stop, space=after)),
        ("no tab stop of the paragraph's own, default stops every 36 pt, the picture centred "
         f"between the margins: the tab in the first line's right part, after "
         f"{PART_TAB_WORDS + 2} words that fill the left part and one word in the right part",
         para(part_picture(3, "center") + right_part(3), space=after)),
    ]
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-wrap-parts-tab{suffix}",
        "Where Word puts the text after a tab in a line beside a floating picture of 60 x 160 "
        "pt centred between the margins, wrapped square on both sides with no distances: a tab "
        "stop at 120 pt with the tab in the first line's left part and in its right part, and "
        f"default stops with the tab in its right part; in compatibility mode {mode}",
        part_cases(cases) + para(run("End of the document.")),
        mode=mode,
        media=(WRAP_PICTURE,),
    )


# Where Word ends a line after a solidus (#616, item 1 and its comments; for #504 and #630).
# Each case's paragraph holds "Case NN " and one word with a solidus, with a right indent that
# leaves a line about halfway between the end of the text up to and including the solidus
# and the end of the first visible character after it: the text up to the solidus fits on
# the line and the rest of the word does not. The tests measure the widths: Calibri by
# Carlito's advances, Noto Sans by the TrueType Noto Sans of tests/fonts-word. The East Asian
# text is in fonts Windows has: SimSun, whose characters and fullwidth forms are 1 em wide
# (the Word reference of tests/corpus/generated/contract-zh shows it), and Malgun Gothic,
# whose Hangul advance no measurement here gives, so that case holds for any advance from
# 0.8 to 1 em. The solidus, an ASCII character, is in Calibri (the w:ascii font) in every
# case but those in Noto Sans.
SOLIDUS_FONTS = {
    "calibri": ("in Calibri 11 pt", ""),
    "noto": ("in Noto Sans 11 pt",
             '<w:rFonts w:ascii="Noto Sans" w:hAnsi="Noto Sans" w:eastAsia="Noto Sans" '
             'w:cs="Noto Sans"/>'),
    "simsun": ("the Chinese in SimSun (w:eastAsia, language zh-CN), 1 em wide, the solidus in "
               "Calibri, 11 pt",
               '<w:rFonts w:eastAsia="SimSun"/><w:lang w:eastAsia="zh-CN"/>'),
    "malgun": ("the Hangul in Malgun Gothic (w:eastAsia, language ko-KR), the solidus in "
               "Calibri, 11 pt, placed for any Hangul advance from 0.8 to 1 em",
               '<w:rFonts w:eastAsia="Malgun Gothic"/><w:lang w:eastAsia="ko-KR"/>'),
}
# The inline picture of the case of a solidus before a picture: 12 x 8 pt.
SOLIDUS_PICTURE = ("image1.png", grey_png(24, 16, 96))
SOLIDUS_CASES = [
    # (what the case holds, its font, the text up to and including the solidus, the rest of
    # the word ("\t" for a tab, None for the inline picture), the line's width in twips)
    ("Latin words joined by a solidus", "calibri", "and/", "or", 1220),
    ("Greek words joined by a solidus", "noto", "της/", "των", 1342),
    ("Cyrillic words joined by a solidus", "noto", "и/", "или", 1145),
    ("a URL", "calibri", "https://example.com/", "a/b", 2773),
    ("a path", "calibri", "docs/reports/", "summary.txt", 2019),
    ("digits on both sides of a solidus", "calibri", "2016/", "679", 1327),
    ("a digit before a solidus and letters after it", "calibri", "679/", "EU", 1214),
    ("a solidus before a hyphen", "noto", "τιμή/", "-ών", 1428),
    ("a word with a solidus wider than the line", "calibri", "Interoperability/",
     "Standardisation", 2271),
    ("a solidus before a space", "calibri", "and/", " or", 1245),
    ("a solidus before a tab", "calibri", "and/", "\tor", 1220),
    ("a solidus before a closing parenthesis", "calibri", "(and/", ")", 1262),
    ("a solidus before an inline picture of 12 x 8 pt", "calibri", "and/", None, 1282),
    ("a solidus before an em dash", "calibri", "and/", "—or", 1262),
    ("Chinese characters joined by a solidus", "simsun", "東/", "京", 1156),
    ("Chinese characters joined by a solidus", "simsun", "和/", "或", 1156),
    ("a solidus before a corner bracket", "simsun", "東/", "「京」", 1156),
    ("a solidus before a fullwidth parenthesis", "simsun", "東/", "（京）", 1156),
    ("a solidus before a fullwidth Latin letter", "simsun", "東/", "Ａ", 1156),
    ("Hangul words joined by a solidus", "malgun", "한국/", "조선", 1310),
    ("Latin words joined by a solidus in a paragraph with w:wordWrap off", "calibri", "and/",
     "or", 1220),
]


TAB = "\t"


def solidus_run(value: str, props: str) -> str:
    """A run of the text with these run properties, a w:tab for each tab in it."""
    inner = "<w:tab/>".join(text(piece) for piece in value.split(TAB))
    return f"<w:r>{f'<w:rPr>{props}</w:rPr>' if props else ''}{inner}</w:r>"


def solidus_case(n: int, what: str, font: str, head: str, tail: str | None, width: int) -> str:
    description, props = SOLIDUS_FONTS[font]
    word = head + (tail if tail is not None else "")
    if tail is None:
        after = "inline picture after it"
    else:
        visible = tail.lstrip()
        spaces = {"": "it", " ": "the space", TAB: "the tab"}[tail[:len(tail) - len(visible)]]
        after = f'"{visible[0]}" after {spaces}'
    label = (f'Case {n:02d}: {what}, "{word.replace(TAB, "[tab]")}", {description}; a line of '
             f'{width / 20:g} pt holds "Case {n:02d} {head}" but not the {after}')
    content = solidus_run(f"Case {n:02d} {head}", props)
    if tail is None:
        content += picture_run(inline_drawing(1, 12, 8,
                                              drawing_picture(SOLIDUS_PICTURE[0], 12, 8)))
    else:
        content += solidus_run(tail, props)
    no_wrap = '<w:wordWrap w:val="0"/>' if "w:wordWrap off" in what else None
    return (para(solidus_run(label, props), space=spacing(before=6), keep_next=True)
            + para(content, space=no_wrap, ind={"right": TEXT_W - width}))


def solidus_break(mode: int) -> Doc:
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-solidus-break{suffix}",
        "Where Word ends a line after a solidus: a line that holds the text up to and including "
        "the solidus and not the rest of the word, in Latin, Greek and Cyrillic words, a URL, a "
        "path, digits, before a hyphen, in a word wider than the line, before a space, a tab, a "
        "closing parenthesis, an inline picture and an em dash, between Chinese characters in "
        "SimSun, before a corner bracket, a fullwidth parenthesis and a fullwidth Latin "
        "letter, between Hangul words in Malgun Gothic, and with w:wordWrap off; in "
        f"compatibility mode {mode}",
        "".join(solidus_case(n, *case) for n, case in enumerate(SOLIDUS_CASES, 1))
        + para(run("End of the document.")),
        mode=mode,
        media=(SOLIDUS_PICTURE,),
    )


# A horizontal rule in a table cell merged across grid columns by the legacy w:hMerge
# (ECMA-376 Part 1, §17.4.22: a cell that restarts the merge, then cells that continue it),
# beside the same merge written with w:gridSpan (#683): the width Word gives the rule and the
# text of the merged cell. The grid's columns are 75, 125 and 175 pt, of a table with a fixed
# layout, so that the columns are the grid's. Every cell but one that continues a merge holds
# two rules 1.5 pt tall, the first at 100 % of the text's width (o:hrpct 1000), the second as
# Word inserts it from Borders (width 0, no o:hrpct), and then its text: in a merged cell
# words enough to wrap, in any other its column's number and width. Liberation Sans 11 pt.
MERGE_GRID = [1500, 2500, 3500]
MERGE_TEXT = ("Text of the cell, with words enough to run onto more lines than one, so that "
              "where its lines end shows the width Word gives the text of the cell.")
LIBERATION_DEFAULTS = " ".join(f'w:{slot}="{CELL_FONT}"'
                               for slot in ("ascii", "hAnsi", "eastAsia", "cs"))


def merge_rules(shape: str) -> str:
    """The two rules of a cell, of the shape ids <shape>a and <shape>b."""
    return (para(vml_rule(f"{shape}a", "width:0;height:1.5pt", ' o:hrpct="1000"'))
            + para(vml_rule(f"{shape}b", "width:0;height:1.5pt")))


def merge_columns(first: int, last: int) -> str:
    """How a label names the grid columns first to last, counted from 1."""
    joined = " and " if last == first + 1 else " to "
    return f"{first}{joined}{last}"


def merge_table(n: int, merged: tuple[int, int], kind: str, grid: list[int]) -> str:
    """Case n's table over grid: its first row merges the columns merged (first and last,
    counted from 1) by kind, hMerge or gridSpan, the other columns cells of their own, and
    with more than one column a second row has a cell in every column."""
    first, last = merged

    def own(row: int, k: int) -> tuple[str, str]:
        content = merge_rules(f"c{n:02d}r{row}k{k}") + para(
            run(f"Column {k}, {grid[k - 1] / 20:g} pt"))
        return cell(content, width(grid[k - 1], "dxa"))

    rules_and_text = merge_rules(f"c{n:02d}r1k{first}") + para(run(MERGE_TEXT))
    row = [own(1, k) for k in range(1, first)]
    if kind == "hMerge":
        row.append(cell(rules_and_text,
                        width(grid[first - 1], "dxa") + '<w:hMerge w:val="restart"/>'))
        row += [cell(para(), width(grid[k - 1], "dxa") + "<w:hMerge/>")
                for k in range(first + 1, last + 1)]
    elif kind == "gridSpan":
        span = last - first + 1
        tc_pr = width(sum(grid[first - 1:last]), "dxa")
        if span > 1:
            tc_pr += f'<w:gridSpan w:val="{span}"/>'
        row.append(cell(rules_and_text, tc_pr))
    else:
        raise ValueError(f"{kind} is not a way to merge cells")
    row += [own(1, k) for k in range(last + 1, len(grid) + 1)]
    rows = [row]
    if len(grid) > 1:
        rows.append([own(2, k) for k in range(1, len(grid) + 1)])
    return rule_table(rows, grid, tbl_w=(sum(grid), "dxa"), fixed=True)


def rule_hmerge() -> Doc:
    def pt(twips_value: int) -> str:
        return f"{twips_value / 20:g} pt"

    cases = []
    for first, last in ((1, 2), (2, 3), (1, 3)):
        columns = merge_columns(first, last)
        widths = ", ".join(pt(w) for w in MERGE_GRID[first - 1:last])
        together = pt(sum(MERGE_GRID[first - 1:last]))
        others = "".join(f"; its column {k} ({pt(MERGE_GRID[k - 1])}) is a cell of its own"
                         for k in range(1, len(MERGE_GRID) + 1) if not first <= k <= last)
        merged = f"row 1 merges grid columns {columns} ({widths}; {together} together)"
        rest = f"{others}; row 2 has a cell in each column"
        continuing = {1: "one cell that continues it", 2: "two cells that continue it"}
        cases.append((f"{merged} with w:hMerge, one cell that restarts the merge and "
                      f"{continuing[last - first]}{rest}",
                      (first, last), "hMerge", MERGE_GRID))
        cases.append((f"{merged} with w:gridSpan {last - first + 1} in one cell (to compare)"
                      f"{rest}", (first, last), "gridSpan", MERGE_GRID))
    for first, last in ((1, 2), (2, 3), (1, 3)):
        together = sum(MERGE_GRID[first - 1:last])
        cases.append((f"a table of one column of {pt(together)}, as wide as grid columns "
                      f"{merge_columns(first, last)} together, its one cell unmerged (to "
                      "compare)", (1, 1), "gridSpan", [together]))
    body = ""
    for n, (label, merged, kind, grid) in enumerate(cases, 1):
        # Two cases on each page, the hMerge case beside its gridSpan case, and the three
        # one-column tables on the last page.
        body += (para(run(f"Case {n:02d}: {label}"), keep_next=True,
                      page_break_before=n in (3, 5, 7))
                 + merge_table(n, merged, kind, grid)
                 + para(run(f"The paragraph after case {n:02d}."), space=spacing(after=12)))
    return Doc(
        "E-rule-hmerge",
        "The width Word gives a horizontal rule (VML o:hr, 1.5 pt tall, at 100 % with o:hrpct "
        "1000 and as Word inserts it from Borders) and the text in a table cell merged across "
        "two and three grid columns by the legacy w:hMerge, beside the same merges written "
        "with w:gridSpan, rules in unmerged cells of each column, and one-column tables as "
        "wide as each merged cell; fixed layout, columns of 75, 125 and 175 pt, Liberation Sans",
        body + para(run("End of the document.")),
        run_default_fonts=LIBERATION_DEFAULTS,
    )


# The line of a paragraph that holds only an inline picture (#684). Word's reference of
# E-cut-lines-shapes lays out a 0 pt line and a 1.5 pt rule, each alone in a paragraph of
# Calibri 11 pt, in a line as tall as an empty one; these documents go on from there to
# pictures taller than the empty line. In Liberation Sans 11 pt the paragraph mark's ascent
# is 9.96 pt and its line 12.65 pt, of which 0.36 pt is the font's line gap (hhea lineGap),
# which the legacy w:compat option noLeading leaves out: 12.29 pt. The pictures, 72 pt wide,
# are as tall as OBJECT_LINE_SIZES, below the mark's ascent, between it and the line without
# and with the gap, and above. In each case a label, the paragraph of the picture and a
# paragraph of text follow one another without space between them; an empty paragraph in
# the place of the picture's, first and last, gives the lines to compare.
OBJECT_LINE_SIZES = (1, 8, 9, 10, 11, 12, 12.3, 12.6, 13, 14, 20)
OBJECT_LINE_PICTURE = ("image1.png", grey_png(96, 16))


def object_line_height(mode: int, no_leading: bool) -> Doc:
    def case(n: int, label: str, middle: str) -> str:
        return (para(run(f"Case {n:02d}: {label}"), keep_next=True)
                + middle + para(run(f"The paragraph after case {n:02d}.")))

    empty = "the next paragraph is empty (to compare)"
    sizes = OBJECT_LINE_SIZES
    body = case(1, empty, para(keep_next=True))
    for n, size in enumerate(sizes, 2):
        picture = picture_run(inline_drawing(n, 72, size,
                                             drawing_picture("image1.png", 72, size)))
        body += case(n, "the next paragraph holds only an inline picture 72 pt wide and "
                     f"{size:g} pt tall", para(picture, keep_next=True))
    body += case(len(sizes) + 2, empty, para(keep_next=True))
    name = "E-object-line-height" + ("-noleading" if no_leading else "")
    flag = ""
    if no_leading and mode == 15:
        flag = (", with the w:compat option noLeading in mode 15, whose re-saved copy shows "
                "whether Word keeps the option there")
    elif no_leading:
        flag = (f", with the w:compat option noLeading in compatibility mode {mode}, where "
                "Word keeps and applies legacy w:compat options it drops in mode 15, such as "
                "doNotUseIndentAsNumberingTabStop")
    elif mode != 15:
        flag = f", in compatibility mode {mode}"
    if mode != 15:
        name += f"-{mode}"
    listed = ", ".join(f"{size:g}" for size in sizes[:-1]) + f" or {sizes[-1]:g}"
    return Doc(
        name,
        "How tall Word makes the line of a paragraph that holds only an inline picture 72 pt "
        f"wide and {listed} pt tall, between a label and a paragraph of text, beside empty "
        "paragraphs; Liberation Sans 11 pt, its ascent 9.96 pt and its line 12.65 pt with its "
        f"line gap of 0.36 pt, 12.29 pt without{flag}",
        body + para(run("End of the document.")),
        mode=mode,
        compat_flags=("noLeading",) if no_leading else (),
        run_default_fonts=LIBERATION_DEFAULTS,
        media=(OBJECT_LINE_PICTURE,),
    )


# The height of a line of Calibri 11 pt text that holds a tab in another font or size (#687).
# Word's reference of E-tab-leader-no-underscore keeps such a line as tall as Calibri's with
# the tab in Officewright Test Symbol, whose only character map is a symbol one (U+F020 to
# U+F0FF). Noto Sans, taller than Calibri, has Unicode character maps, but neither maps
# U+0009, as no Windows character map of a test font does, so the tabs in these two fonts are
# in a font without a character for them. Calibri is not a test font, and whether its
# character map has U+0009 is not known here. Each case is a label line, then the case's
# line: Calibri text, the tab to a left stop at 216 pt and more Calibri text; or the tab
# alone; or an x in the tab's font and size in place of the tab, which gives that font's own
# line to compare.
TAB_HEIGHT_FONTS = (SYMBOL_FONT, "Noto Sans", "Calibri")
TAB_HEIGHT_STOP = 4320


def tab_line_height() -> Doc:
    cases = []
    for font in TAB_HEIGHT_FONTS:
        for size in (11, 20):
            for leader in (None, "dot"):
                compare = " (to compare)" if (font, size) == ("Calibri", 11) else ""
                label = f"tab in {font} {size} pt, {leader or 'no'} leader{compare}"
                content = (run("Text before the tab") + tab(font, size)
                           + run("text after the tab"))
                cases.append((label, content, leader))
    for font in TAB_HEIGHT_FONTS:
        cases.append((f"only a tab in {font} 20 pt, no leader", tab(font, 20), None))
    for font in TAB_HEIGHT_FONTS:
        for size in (11, 20):
            if (font, size) == ("Calibri", 11):
                continue
            x = symbol_codes("x") if font == SYMBOL_FONT else "x"
            code = ", the symbol code F078" if font == SYMBOL_FONT else ""
            cases.append((f"an x in {font} {size} pt{code} (to compare)",
                          run("Text before the x ") + run(x, font, size) + run(" text after"),
                          None))
    # The lines with a tab between text take page 1, the others page 2, so that no case's
    # two lines go over a page however tall Word makes them.
    first_alone = 1 + sum(1 for label, _, _ in cases if label.startswith("tab in "))
    body = ""
    for n, (label, content, leader) in enumerate(cases, 1):
        stop = ("left", TAB_HEIGHT_STOP, leader) if leader else ("left", TAB_HEIGHT_STOP)
        body += (para(run(f"Case {n:02d}: {label}"), page_break_before=n == first_alone)
                 + para(content, tabs=[stop]))
    return Doc(
        "E-tab-line-height",
        "How tall Word makes a line of Calibri 11 pt text that holds a tab in another font or "
        "size: a tab in Officewright Test Symbol, whose only character map is a symbol one, "
        "in Noto Sans, whose Unicode character maps have no U+0009 either, and in Calibri, at "
        "11 and 20 pt, without and with a dot leader to a left stop at 216 pt, between "
        "Calibri text; lines holding only such a tab at 20 pt; and lines with an x in each "
        "font and size in place of the tab (to compare), from a new page; each case a label "
        "line and the case's line, which has the stop too",
        body + para(run("End of the document.")),
    )


# The room below which Word cuts a header (#548): it cut with 14.5 pt of room
# (E-header-cut-distance case 01, A4, a header and a footer of 33 lines) and not with 19.9 pt
# (E-header-cut-threshold case 16, A5, a header alone). Each group of sections leaves the
# body 15 to 19 pt, a point more in each, by moving a header of lines of exact 12 pt away
# from the top edge, so that a fixed amount, a share of the page's height, an effect of the
# footer and one line of the document grid give different switches: on A4 under a footer of
# 33 lines and without one, on A5 without a footer and under one of 20 lines, and on A3
# without one, under a grid of 18 pt (w:linePitch 360, which Word writes); and on A4 without
# a footer under a grid of 24 pt, more than any of the rooms. A footer stands 35.4 pt from
# the bottom edge and reaches above the bottom margin; every header and footer is taller than
# 0.4 of its page, so that a cut shows in both; every header stands 30 to 41 pt from the top
# edge, so that the groups differ in the page, the footer and the grid alone.
HEADER_ROOM_GROUPS = [
    # (page, its size in twips, header lines, footer lines or 0, the grid's pitch in twips)
    ("A4", (PAGE_W, PAGE_H), 30, 33, 360),
    ("A4", (PAGE_W, PAGE_H), 60, 0, 360),
    ("A5", A5, 39, 0, 360),
    ("A5", A5, 22, 20, 360),
    ("A3", A3, 89, 0, 360),
    ("A4", (PAGE_W, PAGE_H), 60, 0, 480),
]
HEADER_ROOMS = (15, 16, 17, 18, 19)


def header_cut_room() -> Doc:
    cases = []
    for page, size, count, footer, pitch in HEADER_ROOM_GROUPS:
        # The body ends at the bottom margin, or above a footer taller than it.
        bottom = size[1] - (708 + 240 * footer if footer else MARGIN)
        for room in HEADER_ROOMS:
            distance = bottom - 240 * count - twips(room)
            footer_label = f"footer {footer}" if footer else "no footer"
            grid_label = "" if pitch == 360 else f"grid {pitch / 20:g} pt, "
            cases.append((f"{page}, header {count} at {distance / 20:g} pt, {footer_label}, "
                          f"{grid_label}{room} pt left",
                          exact_lines_para("header", count),
                          exact_lines_para("footer", footer) if footer else "",
                          {"size": size, "header_distance": distance,
                           "grid": f'<w:docGrid w:linePitch="{pitch}"/>'}))
    body, parts, last = cut_sections(cases, empty_footers=True)
    return Doc(
        "E-header-cut-room",
        "With how much room left to the body Word stops cutting a header: 15, 16, 17, 18 and "
        "19 pt, set by the header's distance from the top edge, 30 to 41 pt, on A4 under a "
        "footer of 33 lines and without a footer, on A5 without a footer and under a footer "
        "of 20 lines, and on A3 without a footer, under a document grid of 18 pt (w:linePitch "
        "360); and on A4 without a footer under a grid of 24 pt (w:linePitch 480); headers "
        "and footers of exact 12 pt lines, each label giving the page, the header's lines and "
        "distance from the top edge, the footer's lines, a grid other than 18 pt and the room; "
        "a section without a footer has an empty one of its own, so that it shows none",
        body,
        headers=parts,
        last_section=last,
    )


# The rest of #314's open cases, from Word's references of batch 14.
#
# E-anchor-character-letter: Word put the anchor of E-anchor-column-character's "…01, " at
# the end of "01,", before the space ahead of the anchor's run, not at the next word. Here
# the anchor follows a letter M, 9.4 pt wide in Calibri 11 pt, almost four times a space, so
# that the left and right edges of the letter before it lie far apart; one space and two;
# and nothing, first in its paragraph.
# Each picture lies 18 pt below its paragraph's top, within its 60 pt after, as there.
def anchor_character_letter() -> Doc:
    def anchored(n: int, across: tuple[str, float | str], before: str | None) -> str:
        picture = floating_picture(n, ANCHOR_SIZE, across, ("paragraph", 18))
        head = "" if before is None else run(f"Words before the anchor of case {n:02d},{before}")
        return para(head + picture + run("MMM and words after it."), space=spacing(after=60))

    letter, space, spaces = " MMM", " ", "  "
    cases = [
        ("0 pt from the character of the anchor, right after the letter M",
         anchored(1, ("character", 0), letter)),
        ("aligned left against the character of the anchor, right after the letter M",
         anchored(2, ("character", "left"), letter)),
        ("centred on the character of the anchor, right after the letter M",
         anchored(3, ("character", "center"), letter)),
        ("aligned right against the character of the anchor, right after the letter M",
         anchored(4, ("character", "right"), letter)),
        ("0 pt from the character of the anchor, after a space", anchored(5, ("character", 0),
                                                                        space)),
        ("0 pt from the character of the anchor, after two spaces",
         anchored(6, ("character", 0), spaces)),
        ("0 pt from the character of the anchor, first in its paragraph",
         anchored(7, ("character", 0), None)),
    ]
    body = "".join(para(run(f"Case {n:02d}: {label}"), keep_next=True) + content
                   for n, (label, content) in enumerate(cases, 1))
    return Doc(
        "E-anchor-character-letter",
        "Where Word puts a floating picture of 96 x 48 pt placed across from the character of "
        "its anchor when the anchor follows a letter directly (an offset of 0 pt, aligned "
        "left, centred and right), one space or two, or nothing, first in its paragraph; the "
        "anchor's line Calibri 11 pt, the picture 18 pt below its paragraph's top, no wrapping",
        body + para(run("End of the document.")),
        media=(ANCHOR_PICTURE,),
    )


# E-anchor-paragraph-align: Word put a picture centred on or aligned to the bottom of its
# paragraph of five lines, anchored in line 1, where it put one aligned to the top. These move
# the anchor to line 3 and line 5, and make the paragraph one line, shorter than the picture.
# As in E-anchor-paragraph-line, an empty line of exact 36 pt above each paragraph and its 36
# pt after keep the label and the next case clear of a picture that reaches past it.
def anchor_paragraph_align() -> Doc:
    def picture(n: int, align: str) -> str:
        return floating_picture(n, ANCHOR_SIZE, ("margin", FIRST_ACROSS), ("paragraph", align))

    words = {"center": "centred on", "bottom": "aligned bottom against",
             "top": "aligned top against"}
    cases = []
    for count, line, aligns in ((5, 3, ("center", "bottom", "top")), (5, 5, ("center", "bottom")),
                                (1, 1, ("center", "bottom", "top"))):
        for align in aligns:
            n = len(cases) + 1
            compare = " (to compare)" if align == "top" else ""
            if count == 1:
                what = ("its paragraph of one line" if align == "top"
                        else "its paragraph of one line, shorter than the picture")
            else:
                what = f"its paragraph of five lines, anchored in line {line}"
            cases.append((f"{words[align]} {what}{compare}",
                          case_lines(n, count, line, picture(n, align),
                                     space=spacing(after=36), keep_lines=True)))
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), keep_next=True)
        + para("", space=spacing(line=("exact", 36)), keep_next=True) + content
        for n, (label, content) in enumerate(cases, 1))
    return Doc(
        "E-anchor-paragraph-align",
        "Where Word puts a floating picture of 96 x 48 pt centred on, aligned to the bottom of "
        "and aligned to the top of its paragraph: a paragraph of five lines anchored in line 3 "
        "and in line 5, and a paragraph of one line, shorter than the picture; the lines "
        "Calibri 11 pt, no wrapping",
        body + para(run("End of the document.")),
        media=(ANCHOR_PICTURE,),
    )


# E-anchor-stack-equal: Word stacks floating pictures by relativeHeight whatever the order they
# are written in. These give two overlapping pictures one relativeHeight, in front of the text
# and behind it, each order written, and anchored in two paragraphs. The pictures are placed
# from the margins, the dark one 30 pt down and the light one 48 pt right of it and 24 pt
# below, under the label's line at the top of each page.
def anchor_stack_equal() -> Doc:
    def picture(n: int, name: str, at: int, height: int, behind: bool) -> str:
        return floating_picture(n, ANCHOR_SIZE, ("margin", 100 + 48 * at),
                                ("margin", 30 + 24 * at), name, behind=behind,
                                relative_height=height)

    dark, light = DARK_PICTURE[0], LIGHT_PICTURE[0]
    cases = [
        # (label, the objects of the label's paragraph, the objects of the text's)
        ("both in front, one relativeHeight, dark written first", False, "", "dark light"),
        ("both in front, one relativeHeight, light written first", False, "", "light dark"),
        ("both behind the text, one relativeHeight, dark written first", True, "",
         "dark light"),
        ("both behind the text, one relativeHeight, light written first", True, "",
         "light dark"),
        ("both in front, one relativeHeight, dark anchored here, light below", False, "dark",
         "light"),
        ("both in front, one relativeHeight, light anchored here, dark below", False, "light",
         "dark"),
    ]
    body = ""
    ids = iter(range(1, 2 * len(cases) + 1))
    for n, (label, behind, here, below) in enumerate(cases, 1):
        height = 251659264 + 2048 * (n - 1)

        def objects(names: str) -> str:
            return "".join(picture(next(ids), {"dark": dark, "light": light}[name],
                                   int(name == "light"), height, behind)
                           for name in names.split())

        body += (para(objects(here) + run(f"Case {n:02d}: {label}"), page_break_before=n > 1)
                 + para(objects(below) + stack_text(n)))
    return Doc(
        "E-anchor-stack-equal",
        "In which order Word stacks two overlapping floating pictures of 96 x 48 pt, dark and "
        "light grey, of one relativeHeight: in front of the text and behind it (behindDoc), "
        "the dark one written first and the light one, and in front of the text anchored in "
        "two paragraphs, the label's and the next; placed from the margins, one case to a "
        "page, no wrapping",
        body + para(run("End of the document.")),
        media=(DARK_PICTURE, LIGHT_PICTURE),
    )


# E-anchor-inside-strip: with a gutter, E-anchor-inside-outside shows where the inside and
# outside margin areas start; aligned right, centred and aligned left in them, these
# pictures show where they end, so how wide the inside one is, beside the left and right
# margin areas. Each placement on an odd and the next, even page, a gutter of 36 pt on every
# page, the picture 400 pt below the page's top, under the label.
INSIDE_STRIP = (
    ("aligned right in insideMargin", ("insideMargin", "right")),
    ("centred in insideMargin", ("insideMargin", "center")),
    ("aligned left in outsideMargin", ("outsideMargin", "left")),
    ("centred in outsideMargin", ("outsideMargin", "center")),
    ("aligned right in leftMargin", ("leftMargin", "right")),
    ("aligned left in rightMargin", ("rightMargin", "left")),
)


def anchor_inside_strip(mirror: bool) -> Doc:
    cases, n = [], 1
    for label, across in INSIDE_STRIP:
        for parity in ("odd", "even"):
            cases.append((f"{label}; page {n}, {parity}",
                          floating_picture(n, MARGIN_SIZE, across, ("page", 400))))
            n += 1
    suffix = "-mirror" if mirror else ""
    settings = "with" if mirror else "without"
    return Doc(
        f"E-anchor-inside-strip{suffix}",
        "How wide Word makes the inside and outside margin areas with a gutter of 36 pt: a "
        "floating picture of 48 x 24 pt aligned right and centred in insideMargin, aligned "
        "left and centred in outsideMargin, aligned right in leftMargin and left in "
        "rightMargin, each on an odd and an even page; "
        f"{settings} mirrored margins (w:mirrorMargins), the margins 72 pt on the left and "
        "top and 144 pt on the right and bottom, no wrapping",
        paged_cases(cases) + para(run("End of the document.")),
        media=(ANCHOR_PICTURE,),
        last_section=wide_margins(gutter=GUTTER),
        mirror_margins=mirror,
    )


# #785: columns, the sections that start inside a page, note placement beneath the text and
# absolute position tabs. The columns documents number every line with its case, so that the
# column and page of each line can be read from the PDF's text. Their body is A4 with 72 pt
# margins: 451.3 pt wide and 697.9 pt tall, which holds 34 lines of exact 20 pt.
COLUMN_FONT = "Liberation Sans"
COLUMN_FONTS = (f'w:ascii="{COLUMN_FONT}" w:hAnsi="{COLUMN_FONT}" '
                f'w:eastAsia="{COLUMN_FONT}" w:cs="{COLUMN_FONT}"')
ONE_COLUMN = '<w:cols w:space="708"/>'
COLUMN_BREAK = '<w:r><w:br w:type="column"/></w:r>'
# Explicit widths of 100 and 250 pt with 50 pt between.
UNEQUAL_WIDTHS = ((2000, 1000), (5000, None))
FILL_WORDS = ("plain words that run on across the width of a column so that the justified lines "
              "show both of its edges ") * 3


def columns(num: int, *, space: int = 708, sep: bool = False,
            widths: tuple[tuple[int, int | None], ...] = (),
            equal_width: bool | None = None) -> str:
    """A section's w:cols: num columns, space twips between equal ones, a line between them
    (w:sep), and w:col children as (w:w, w:space) pairs."""
    attributes = f' w:num="{num}" w:space="{space}"'
    if sep:
        attributes += ' w:sep="1"'
    if equal_width is not None:
        attributes += f' w:equalWidth="{int(equal_width)}"'
    cols = "".join(f'<w:col w:w="{w}"' + (f' w:space="{s}"' if s is not None else "") + "/>"
                   for w, s in widths)
    return f"<w:cols{attributes}>{cols}</w:cols>" if cols else f"<w:cols{attributes}/>"


def col_line(value: str, lead: str = "", height: float = 20, **props) -> tuple[str, dict]:
    """A paragraph of one line of exact height, without widow control, as (runs, properties);
    lead is put before its text."""
    props.setdefault("widow_control", False)
    props.setdefault("space", spacing(before=0, after=0, line=("exact", height)))
    return lead + run(value), props


def col_lines(prefix: str, count: int, first: int = 1) -> list[tuple[str, dict]]:
    return [col_line(f"{prefix} L{n:02d}") for n in range(first, first + count)]


def broken_column(prefix: str, before: int, after: int) -> list[tuple[str, dict]]:
    """before lines, then after lines of which the first starts with a column break."""
    found = col_lines(prefix, before) + col_lines(prefix, after, before + 1)
    found[before] = col_line(f"{prefix} L{before + 1:02d}", COLUMN_BREAK)
    return found


def section_paragraphs(paragraphs: list[tuple[str, dict]], sect: str | None) -> str:
    """The paragraphs of a section; sect, its w:sectPr, goes into the last one."""
    last = len(paragraphs) - 1
    return "".join(para(content, **props, sect=sect if i == last else None)
                   for i, (content, props) in enumerate(paragraphs))


def labelled_sections(cases: list[tuple[str, list[dict]]]) -> tuple[str, tuple, str]:
    """The body, header parts and last section of cases given as (label, sections). Each
    section is a dict of "paragraphs" and options of section(); a case's first section starts
    on a new page. The label is the one paragraph of the header every section of its case
    refers to, or, for a case whose label is None, part of the body."""
    body, parts, sections = "", [], []
    for n, (label, found) in enumerate(cases, 1):
        refs: tuple = ()
        if label is not None:
            name = f"header{n}.xml"
            parts.append(header_part(name, para(run(label), widow_control=False,
                                                space=EXACT_20)))
            refs = (("headerReference", "default", name),)
        for options in found:
            options = dict(options)
            paragraphs = options.pop("paragraphs")
            options.setdefault("refs", refs)
            sections.append((paragraphs, section(**options)))
    for i, (paragraphs, properties) in enumerate(sections):
        body += section_paragraphs(paragraphs, None if i == len(sections) - 1 else properties)
    return body, tuple(parts), sections[-1][1]


def columns_doc(name: str, purpose: str, cases: list, mode: int = 15, **options) -> Doc:
    body, parts, last = labelled_sections(cases)
    return Doc(name, purpose, body, mode=mode, run_default_fonts=COLUMN_FONTS,
               headers=parts, last_section=last, **options)


def one_column_after(prefix: str, kind: str | None = "continuous") -> dict:
    return {"kind": kind, "paragraphs": [col_line(f"{prefix} after, one column")]}


def in_columns(paragraphs: list, cols: str, kind: str | None = None) -> dict:
    return {"kind": kind, "cols": cols, "paragraphs": paragraphs}


def kept_paragraphs(prefix: str, sizes: tuple[int, ...], **props) -> list[tuple[str, dict]]:
    """Paragraphs of so many lines each of exact 20 pt, numbered by paragraph and line."""
    return [(lines([f"{prefix} p{p} line {n}" for n in range(1, size + 1)]),
             {"space": EXACT_20, **props})
            for p, size in enumerate(sizes, 1)]


# Heights of the one-line paragraphs of E-columns-fill case 7, 220 pt in all: the boundary
# nearest to half lies before the 60 pt line (100 and 120 pt), the first at or past half
# after it (160 and 60), and half of the paragraphs by count are 4 (80 and 140).
FILL_HEIGHTS = (20, 20, 20, 20, 20, 60, 40, 20)


def columns_fill_first(label: str, prefix: str) -> tuple[str, list[dict]]:
    return label, [in_columns(col_lines(prefix, 13), columns(2)), one_column_after(prefix)]


def columns_fill(mode: int = 15) -> Doc:
    two = columns(2)
    cases = [
        columns_fill_first("Case 01: 2 columns, 13 lines, continuous break, 1 column of 1 line",
                           "c01"),
        ("Case 02: 2 columns, 13 lines, next page break, 1 column of 1 line",
         [in_columns(col_lines("c02", 13), two), one_column_after("c02", None)]),
        ("Case 04: 3 columns, 10 lines, continuous break, 1 column of 1 line",
         [in_columns(col_lines("c04", 10), columns(3)), one_column_after("c04")]),
        ("Case 05: 2 columns, 81 lines, continuous break, 1 column of 1 line",
         [in_columns(col_lines("c05", 81), two), one_column_after("c05")]),
        ("Case 06a: 2 columns, paragraphs of 3, 3, 3, 3 and 1 lines, widow control on",
         [in_columns(kept_paragraphs("c06a", (3, 3, 3, 3, 1), widow_control=True), two),
          one_column_after("c06a")]),
        ("Case 06b: 2 columns, paragraphs of 3, 3, 3, 3 and 1 lines, keep lines together",
         [in_columns(kept_paragraphs("c06b", (3, 3, 3, 3, 1), widow_control=False,
                                     keep_lines=True), two), one_column_after("c06b")]),
        ("Case 07: 2 columns, one-line paragraphs of 20, 20, 20, 20, 20, 60, 40, 20 pt",
         [in_columns([col_line(f"c07 L{n:02d} of {h} pt", height=h)
                      for n, h in enumerate(FILL_HEIGHTS, 1)], two), one_column_after("c07")]),
        # Last, since the case is about the document's last section.
        ("Case 03: 2 columns, 13 lines, the last section of the document",
         [in_columns(col_lines("c03", 13), two)]),
    ]
    suffix = "" if mode == 15 else f"-{mode}"
    return columns_doc(
        f"E-columns-fill{suffix}",
        "How two and three columns fill and where Word balances them: 13 lines before a "
        "continuous break, a next page break and at the end of the document, 10 lines in "
        "three columns, more lines than a page, paragraphs of 3 lines with widow control and "
        "with keep lines together, and lines of 20 to 60 pt; Liberation Sans, exact 20 pt "
        f"lines; each case on its own page, named in its header; compatibility mode {mode}",
        cases, mode)


def columns_fill_no_balance(mode: int = 15) -> Doc:
    suffix = "" if mode == 15 else f"-{mode}"
    return columns_doc(
        f"E-columns-fill-nobalance{suffix}",
        "E-columns-fill case 01 with the compatibility flag w:noColumnBalance: two columns of "
        f"13 lines before a continuous break to one column; in compatibility mode {mode}",
        [columns_fill_first("Case 08: 2 columns, 13 lines, continuous break, w:noColumnBalance",
                            "c08")],
        mode, compat_flags=("noColumnBalance",))


def start_case(n: str, label: str, second_taller: bool,
               spaces: tuple[int, int] | None = None) -> tuple:
    """A page of one column, then two columns of 9 lines, then one column again, the three
    parted by continuous breaks; with a column break before line 4 of the columns when the
    second is to be the taller, and spaces, points after the last paragraph before each
    break and before the first one after it."""
    before = [col_line(f"Case {n}: {label}")] + col_lines(f"c{n} above", 2, 2)
    inside = (broken_column(f"c{n} cols", 3, 6) if second_taller
              else col_lines(f"c{n} cols", 9))
    after = col_lines(f"c{n} below", 3)
    if spaces:
        end, start = {"before": 0, "after": spaces[0]}, {"before": spaces[1], "after": 0}
        for found, index, value in ((before, -1, end), (inside, 0, start),
                                    (inside, -1, end), (after, 0, start)):
            found[index][1]["space"] = spacing(**value, line=("exact", 20))
    return None, [{"paragraphs": before},
                  in_columns(inside, columns(2), "continuous"),
                  {"kind": "continuous", "paragraphs": after}]


def justified(prefix: str) -> tuple[str, dict]:
    return (run(f"{prefix} justified: {FILL_WORDS.strip()}."),
            {"widow_control": False, "space": EXACT_20, "jc": "both"})


def page_case_sections(n: str, label: str, above: int, changed: dict,
                       paragraphs: list) -> tuple:
    """A page of the label and above lines in the document's usual section, then a
    continuous section with the changed options."""
    before = [col_line(f"Case {n}: {label}")] + col_lines(f"c{n} above", above, 2)
    return None, [{"paragraphs": before},
                  {"kind": "continuous", "paragraphs": paragraphs, **changed}]


def columns_start(mode: int = 15) -> Doc:
    landscape = {"size": (PAGE_H, PAGE_W), "orient": "landscape"}
    cases = [
        start_case("01a", "1, 2, 1 columns; 9 lines in the 2, balanced", False),
        start_case("01b", "1, 2, 1 columns; 3 lines, column break, 6 lines", True),
        # Unequal, in both orders: the larger, the sum, only the one after and only the one
        # before each give another pair of answers.
        start_case("02a", "as 01a, 18 pt after, 6 pt before at each break", False, (18, 6)),
        start_case("02b", "as 01b, 18 pt after, 6 pt before at each break", True, (18, 6)),
        start_case("02c", "as 01a, 6 pt after, 18 pt before at each break", False, (6, 18)),
        start_case("02d", "as 01b, 6 pt after, 18 pt before at each break", True, (6, 18)),
        page_case_sections(
            "03", "continuous section, left margin 144 pt, right 36 pt", 4,
            {"sides": (2880, 720)},
            col_lines("c03 new", 3) + [justified("c03 first")]
            + col_lines("c03 new", 34, 4) + [justified("c03 last")]),
        page_case_sections(
            "04", "continuous section, top margin 144 pt, bottom 216 pt", 9,
            {"margins": (2880, 4320)}, col_lines("c04 new", 40)),
        page_case_sections(
            "05a", "continuous section on a Letter page (612 x 792 pt)", 4,
            {"size": (12240, 15840)}, col_lines("c05a new", 5)),
        page_case_sections(
            "05b", "continuous section on a landscape A4 page", 4, landscape,
            col_lines("c05b new", 5)),
    ]
    # Last, since a section without references of its own shows the previous one's.
    _, found = page_case_sections(
        "06", "continuous section with a header of 6 lines and a footer of 5", 4,
        {"refs": (("headerReference", "default", "headerB.xml"),
                  ("footerReference", "default", "footerB.xml"))},
        col_lines("c06 new", 45))
    found[0]["refs"] = (("headerReference", "default", "headerA.xml"),
                        ("footerReference", "default", "footerA.xml"))
    cases.append((None, found))
    parts = tuple(
        header_part(f"{kind}{which}.xml", para(
            lines([f"c06 {kind} of section {which}, line {n}" for n in range(1, count + 1)]),
            widow_control=False, space=EXACT_20))
        for kind, which, count in (("header", "A", 1), ("footer", "A", 1),
                                   ("header", "B", 6), ("footer", "B", 5)))
    suffix = "" if mode == 15 else f"-{mode}"
    doc = columns_doc(
        f"E-columns-start{suffix}",
        "Sections that start inside a page: one column to two and back, the first or the "
        "second the taller, without space around the breaks, with 18 pt after and 6 pt before "
        "them, and with 6 and 18; a continuous section "
        "with other side margins, top and bottom margins, page size, orientation, or headers "
        "and footers; Liberation Sans, exact 20 pt lines, each case on its own page; "
        f"compatibility mode {mode}",
        cases, mode)
    return dataclasses.replace(doc, headers=parts)


def columns_break() -> Doc:
    two, three = columns(2), columns(3)
    cases = [
        ("Case 01: 2 columns, a column break before line 4 of 8 lines",
         [in_columns(broken_column("c01", 3, 5), two)]),
        ("Case 02a: as case 01, then a continuous break to 1 column",
         [in_columns(broken_column("c02a", 3, 5), two), one_column_after("c02a")]),
        ("Case 02b: 3 columns, a column break before line 4 of 13, continuous break",
         [in_columns(broken_column("c02b", 3, 10), three), one_column_after("c02b")]),
        ("Case 03: 2 columns, column breaks before lines 4 and 7 of 9 lines",
         [in_columns(broken_column("c03", 3, 3)
                     + [col_line("c03 L07", COLUMN_BREAK)] + col_lines("c03", 2, 8), two)]),
        ("Case 04: 2 columns, a page break before line 4 of 6 lines",
         [in_columns(col_lines("c04", 3) + [col_line("c04 L04", page_break_run())]
                     + col_lines("c04", 2, 5), two)]),
        ("Case 05: 2 columns of 5 lines, then a next column section of 3 lines",
         [in_columns(col_lines("c05 first", 5), two),
          in_columns(col_lines("c05 next", 3), two, "nextColumn")]),
    ]
    return columns_doc(
        "E-columns-break",
        "Breaks inside columns: a column break in the first column, without and with a "
        "continuous break after it, in two and three columns, a column break in the last "
        "column, a page break in the first, and a section that starts in the next column; "
        "Liberation Sans, exact 20 pt lines; each case on its own page, named in its header; "
        "compatibility mode 15",
        cases)


def width_columns(prefix: str, count: int) -> list[tuple[str, dict]]:
    """count columns' content: two lines and a justified paragraph each, every column after
    the first started by a column break."""
    found = []
    for k in range(1, count + 1):
        column = [col_line(f"{prefix} col {k}", COLUMN_BREAK if k > 1 else ""),
                  col_line(f"{prefix} k{k} L2"), justified(f"{prefix} k{k}")]
        found += column
    return found


def half_rule(shape_id: str) -> str:
    """A horizontal rule (o:hr) 1.5 pt tall at 50 % (o:hrpct 500), in a paragraph of its own."""
    return vml_rule(shape_id, "width:0;height:1.5pt", ' o:hrpct="500"')


def columns_shape() -> Doc:
    unequal = columns(2, widths=UNEQUAL_WIDTHS, equal_width=False, sep=True)
    exact = {"widow_control": False, "space": EXACT_20}
    cases = [
        ("Case 01: 2 columns of 100 and 250 pt, 50 pt between, w:sep",
         [in_columns(width_columns("c01", 2), unequal)]),
        ("Case 02: 3 equal columns, w:sep, of 10, 10 and 4 lines",
         [in_columns(col_lines("c02", 10) + [col_line("c02 L11", COLUMN_BREAK)]
                     + col_lines("c02", 9, 12) + [col_line("c02 L21", COLUMN_BREAK)]
                     + col_lines("c02", 3, 22), columns(3, sep=True))]),
        ("Case 03: 3 lines, then columns of 100 and 250 pt, w:sep, 13 lines, balanced",
         [{"paragraphs": col_lines("c03 above", 3)},
          in_columns(col_lines("c03", 13), unequal, "continuous"),
          one_column_after("c03")]),
        ("Case 04: 2 columns of 300 and 250 pt, 50 pt between, on 451.3 pt of text",
         [in_columns(width_columns("c04", 2),
                     columns(2, widths=((6000, 1000), (5000, None)), equal_width=False))]),
        ("Case 06: w:col of 100 and 250 pt, w:num 2, no w:equalWidth",
         [in_columns(width_columns("c06", 2), columns(2, widths=UNEQUAL_WIDTHS))]),
        # Last, since its header holds a rule, which a later section without a header of its
        # own would show. The header is its own part, the label above the rule.
        (None, [{**in_columns([col_line("c07 col 1"), col_line("c07 col 2", COLUMN_BREAK),
                               (half_rule("_x0000_i1026"), exact),
                               col_line("c07 under the rule")],
                              columns(2, widths=UNEQUAL_WIDTHS, equal_width=False)),
                 "refs": (("headerReference", "default", "header7.xml"),)}]),
    ]
    body, parts, last = labelled_sections(cases)
    label = "Case 07: a 50 % rule in column 2 (100 and 250 pt) and one in the header"
    parts += (header_part("header7.xml", para(run(label), **exact)
                          + para(half_rule("_x0000_i1025"), **exact)
                          + para(run("c07 header line under the rule"), **exact)),)
    return Doc(
        "E-columns-shape",
        "Widths, gaps and the line between columns: explicit widths with w:sep, three columns "
        "of unequal length, balanced unequal columns, widths wider than the text, w:col "
        "without w:equalWidth, and a 50 % horizontal rule in a column and in the header; "
        "Liberation Sans, exact 20 pt lines; each case on its own page, named in its header; "
        "compatibility mode 15",
        body, run_default_fonts=COLUMN_FONTS, headers=parts, last_section=last)


def columns_shape_count(name: str, num: int, widths: tuple, label: str, contents: int) -> Doc:
    """A document of its own for a w:num that does not match the number of w:col, which Word
    may refuse to open: contents columns' worth of text, parted by column breaks."""
    return columns_doc(
        name,
        f"E-columns-shape case 05: w:cols of w:num {num} and w:equalWidth 0 with "
        f"{len(widths)} w:col children, which MS-OI29500 2.1.213 c says must match; "
        "Liberation Sans, exact 20 pt lines; compatibility mode 15",
        [(label, [in_columns(width_columns("c05", contents),
                             columns(num, widths=widths, equal_width=False))])])


def columns_shape_fewer() -> Doc:
    return columns_shape_count(
        "E-columns-shape-fewer", 3, ((2000, 600), (3000, None)),
        "Case 05a: w:num 3 and two w:col, of 100 and 150 pt, 30 pt between", 3)


def columns_shape_more() -> Doc:
    return columns_shape_count(
        "E-columns-shape-more", 2, ((1600, 600), (2400, 600), (3000, None)),
        "Case 05b: w:num 2 and three w:col, of 80, 120 and 150 pt, 30 pt between", 3)


# Absolute position tabs (w:ptab, ECMA-376 Part 1, §17.3.3.23; #146, #785). The page is
# Letter with 72 pt margins: 468 pt of text, the middle at 234.
LETTER_SIDES = (1440, 1440)
# A text whose end lies past the middle of the text's width, and one that leaves less than
# the text after a right tab needs, in Calibri 11 pt; the room left ends far from every space
# of that text.
PTAB_PAST_CENTRE = "This text before the tab runs well past the middle of the line, far"
PTAB_NO_ROOM = ("This longer text before the tab fills nearly the whole of the line and leaves "
                "little")
PTAB_AFTER_NO_ROOM = "Right text needing considerably more room"


def ptab(alignment: str, relative_to: str = "margin", leader: str = "none") -> str:
    return (f'<w:r><w:ptab w:relativeTo="{relative_to}" w:alignment="{alignment}" '
            f'w:leader="{leader}"/></w:r>')


def ptab_line(relative_to: str = "margin") -> str:
    """Left, a centre tab, Centre, a right tab, Right."""
    return (run("Left") + ptab("center", relative_to) + run("Centre")
            + ptab("right", relative_to) + run("Right"))


def ptab_tabbed(tab_first: bool) -> tuple[str, dict]:
    """A, a tab, B, a right ptab, C; or A, a centre ptab, B, a tab, C: with left and right
    tab stops at 100 and 300 pt."""
    stops = {"tabs": [("left", 2000), ("right", 6000)]}
    if tab_first:
        return run("A") + tab() + run("B") + ptab("right") + run("C"), stops
    return run("A") + ptab("center") + run("B") + tab() + run("C"), stops


def ptab_cases() -> list[tuple[str, str, str, dict]]:
    """(number, what the label says, runs, paragraph properties) of the cases in the body."""
    indent = {"ind": {"left": 1440, "right": 720}}
    left = {"ind": {"left": 1440}}
    found = [
        ("01", "centre and right ptabs, relative to the margin", ptab_line(), {}),
        ("02a", "relative to the indent, indents of 72 pt left and 36 pt right",
         ptab_line("indent"), indent),
        ("02b", "relative to the margin, indents of 72 pt left and 36 pt right", ptab_line(),
         indent),
        ("03a", "a left ptab relative to the margin after Left, left indent 72 pt",
         run("Left") + ptab("left") + run("After"), left),
        ("03b", "a left ptab relative to the margin first, left indent 72 pt",
         ptab("left") + run("After"), left),
    ]
    for letter, leader in zip("abcd", ("dot", "hyphen", "underscore", "middleDot")):
        found.append((f"04{letter}", f"a right ptab with the leader {leader}",
                      run("Left") + ptab("right", leader=leader) + run("Right"), {}))
    found += [
        ("05a", "a text past the middle before a centre ptab",
         run(PTAB_PAST_CENTRE) + ptab("center") + run("Centre"), {}),
        ("05b", "a text leaving too little room before a right ptab",
         run(PTAB_NO_ROOM) + ptab("right") + run(PTAB_AFTER_NO_ROOM), {}),
        ("06a", "tab stops 100 pt left, 300 pt right: a tab, then a right ptab",
         *ptab_tabbed(True)),
        ("06b", "tab stops 100 pt left, 300 pt right: a centre ptab, then a tab",
         *ptab_tabbed(False)),
        ("07a", "as case 01 in a centred paragraph", ptab_line(), {"jc": "center"}),
        ("07b", "as case 01 in a justified paragraph", ptab_line(), {"jc": "both"}),
    ]
    return found


def ptab_doc() -> Doc:
    def labelled_line(number: str, label: str, runs: str, props: dict) -> str:
        return para(run(f"Case {number}: {label}")) + para(runs, **props)

    cases = ptab_cases()
    body = "".join(labelled_line(*case) for case in cases)
    body += (para(run("Case 08: as case 01 in a table cell 200 pt wide"))
             + rule_table([[cell(para(ptab_line()))]], [4000], tbl_w=(4000, "dxa"),
                          fixed=True))
    header1 = "".join(labelled_line(number, f"in the header, {label}", runs, props)
                      for number, label, runs, props in cases
                      if number in ("01", "02a", "02b", "06a", "06b"))
    page = {"size": LETTER, "margins": (1440, 1440)}
    first = section(refs=(("headerReference", "default", "header1.xml"),), sides=LETTER_SIDES,
                    **page)
    body += para(run("End of the first section."), sect=first)
    ninth = "as case 01, left margin 90 pt, right 54 pt"
    body += labelled_line("09", ninth, ptab_line(), {})
    header2 = labelled_line("09", f"in the header, {ninth}", ptab_line(), {})
    return Doc(
        "E-ptab",
        "Where absolute position tabs (w:ptab) put text: relative to the margin and to the "
        "indent, a left tab to a margin already passed, each leader, text past the tab's "
        "place, beside tab stops, in centred and justified paragraphs, in a table cell, and "
        "in the headers of sections with other side margins; Letter, 72 pt margins, Calibri "
        "11 pt; compatibility mode 15",
        body,
        headers=(header_part("header1.xml", header1), header_part("header2.xml", header2)),
        last_section=section(refs=(("headerReference", "default", "header2.xml"),),
                             sides=(1800, 1080), **page))


# Text lowered and raised by w:position at the foot of a page and below a floating picture
# (#680, for #677 and #676). The text is Noto Sans 10 pt, whose TrueType build, the one
# installed for Word's renders, Word lays out by its typographic metrics (E-line-fonts-truetype:
# a pitch of 14.97 pt at 11 pt): an ascent of 1069 and a descent of 293 of its 1000 units (OS/2
# sTypoAscender and sTypoDescender, no line gap), 10.69 and 2.93 pt, a single line of 13.62
# pt. A line of exact height has its baseline at 0.8 of it (E-line-exact): 16 pt down a line
# of 20 pt. Each case is one paragraph whose lines are broken by w:br and labelled, every run
# and the paragraph mark with the case's properties, no space before or after, and widow
# control off, so that no line moves for a widow or an orphan.
POSITION_FONT, POSITION_SIZE = "Noto Sans", 10
NOTO_ASCENT, NOTO_DESCENT = 1069 / 1000, 293 / 1000
POSITION_EXACT = 20
POSITION_BASELINE = 0.8 * POSITION_EXACT
POSITION_SINGLE = ("auto", 240)
# A superscript in Noto Sans 10 pt as Word draws one in that font (display.rs, #722): at the
# font's OS/2 script size, ySuperscriptYSize 600 of 1000, 6 pt, raised until its top meets the
# top of the text beside it, each measured in whole dots of 600 dpi and then to the half
# point: the ascent at 10 pt, 89 dots (1.069 x 83, 10 pt to the whole dot), 10.68 pt, 10.5 to
# the half point, less the ascent at 6 pt, 53 dots (1.069 x 50), 6.36 pt, 6.5: 4 pt. No
# reference shows yet whether the font's ySuperscriptYOffset, 350 of 1000, holds a superscript
# down as its subscript offset does a subscript (E-subscript-drop): the rise would then be
# 3.5 pt, and the glyphs would end half a point lower.
RAISED_SUPERSCRIPT_SIZE, RAISED_SUPERSCRIPT_RISES = 6, (4, 3.5)
# The page of E-lowered-foot: A4 with a bottom margin of 20 pt, as #677's page has, and a top
# margin of 100.9 pt, so that the body of 721 pt holds 36 lines of exactly 20 pt from its top,
# the 36th from 800.9 to 820.9 pt, 1 pt above the body's bottom at 821.9 pt. Its baseline is
# 16 pt down the line: lowered 30 pt at 846.9 pt, 5 pt past the page's edge at 841.9 pt, the
# glyphs from 836.21 to 849.83 pt; lowered 10 pt at 826.9 pt, the glyphs from 816.21 to
# 829.83 pt, in the bottom margin. No height a line of single spacing may take ends a line
# within 0.8 pt of the body's bottom: 13.62 pt without the lowering (the 53rd line ends 0.86
# pt past it), 32.93 pt from the line's baseline down to the lowered glyphs' bottom (the 22nd,
# 3.46 pt past it) and 43.62 pt with the lowering added to the line (the 17th, 20.54 pt past
# it).
LOWERED_BOTTOM = 400
LOWERED_LINES = 36
LOWERED_TOP = PAGE_H - LOWERED_BOTTOM - twips(LOWERED_LINES * POSITION_EXACT + 1)
# The page of E-raised-below-picture: A4 with a bottom margin of 10 pt, so that the body ends
# at 831.9 pt and the first line below each picture starts inside it, as in #676.
RAISED_BOTTOM = 200
POSITION_PICTURE = WRAP_PICTURE


def position_props(position: float = 0, vert_align: str | None = None) -> str:
    """The children of the w:rPr of Noto Sans 10 pt text raised (positive) or lowered by
    position points (w:position, in half-points), or set as a superscript or subscript
    (w:vertAlign), in the order of CT_RPr."""
    f = attr(POSITION_FONT)
    shift = f'<w:position w:val="{half_points(position)}"/>' if position else ""
    align = f'<w:vertAlign w:val="{vert_align}"/>' if vert_align else ""
    return (f'<w:rFonts w:ascii="{f}" w:hAnsi="{f}" w:eastAsia="{f}" w:cs="{f}"/>'
            f"{shift}{size_props(POSITION_SIZE)}{align}")


def position_case(n: int, label: str, count: int, props: str, line: tuple[str, float],
                  objects: str = "") -> str:
    """Case n's paragraph, from a new page after case 01: the objects' runs, then count lines
    broken by w:br, "Case NN line 01: <label>" and then "Case NN line KK", every run and the
    paragraph mark with the run properties props; line spacing line, as spacing() takes it,
    no space before or after, widow control off."""
    values = [f"Case {n:02d} line 01: {label}"] + [f"Case {n:02d} line {k:02d}"
                                                    for k in range(2, count + 1)]
    inner = "<w:br/>".join(text(value) for value in values)
    return para(objects + f"<w:r><w:rPr>{props}</w:rPr>{inner}</w:r>",
                page_break_before=n > 1, widow_control=False,
                space=spacing(before=0, after=0, line=line), mark=props)


def lowered_foot(mode: int) -> Doc:
    exact = ("exact", POSITION_EXACT)
    cases = [
        ("lowered 30 pt (w:position -60), lines of exactly 20 pt", 40, -30, exact),
        ("lowered 30 pt (w:position -60), single spacing", 60, -30, POSITION_SINGLE),
        ("lowered 10 pt (w:position -20), lines of exactly 20 pt", 40, -10, exact),
    ]
    body = "".join(position_case(n, label, count, position_props(position), line)
                   for n, (label, count, position, line) in enumerate(cases, 1))
    return Doc(
        f"E-lowered-foot{'' if mode == 15 else f'-{mode}'}",
        "Where Word puts lines of Noto Sans 10 pt lowered by w:position at the foot of a page: "
        "lowered 30 pt, past the page's edge, in lines of exactly 20 pt and of single spacing, "
        "and lowered 10 pt, into the bottom margin, in lines of exactly 20 pt; each case one "
        "paragraph from the top of a page, its lines broken by w:br, widow control off, on A4 "
        f"with a bottom margin of {LOWERED_BOTTOM / 20:g} pt, whose body holds {LOWERED_LINES} "
        f"lines of 20 pt and 1 pt; in compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
        last_section=section(margins=(LOWERED_TOP, LOWERED_BOTTOM)),
    )


def raised_below_picture(mode: int) -> Doc:
    page, margin, column = PAGE_H / 20, MARGIN / 20, TEXT_W / 20
    single = (NOTO_ASCENT + NOTO_DESCENT) * POSITION_SIZE
    # How far below a line's top its glyphs end. Raised text in a single line: the line's
    # ascent is the font's and the rise, and the glyphs end their descent below a baseline
    # raised by that rise, 13.62 pt down, as those of plain text do, while the line's baseline
    # is 30.69 pt down. A superscript: its descent at the size it is drawn below a baseline
    # raised by its rise from the baseline of the line of exact height, 13.758 pt down, or
    # 14.258 pt if its rise is the smaller one; the middle of the two is what is placed, so
    # that the end is 0.75 to 1.25 pt from the edge meant whichever it is.
    superscript = (POSITION_BASELINE - sum(RAISED_SUPERSCRIPT_RISES) / 2
                   + NOTO_DESCENT * RAISED_SUPERSCRIPT_SIZE)
    raised = ("raised 20 pt, single spacing, glyphs end 1 pt", position_props(20),
              POSITION_SINGLE, single)
    superscripts = ("superscripts, exactly 20 pt, glyphs end about 1 pt",
                    position_props(vert_align="superscript"), ("exact", POSITION_EXACT),
                    superscript)
    plain = ("not raised, single spacing, glyphs end 1 pt", position_props(), POSITION_SINGLE,
             single)
    edges = {"the page's edge": page, "the body's bottom": page - RAISED_BOTTOM / 20}
    cases = [(kind, edge, side) for kind in (raised, superscripts) for edge in edges
             for side in ("above", "past")]
    cases += [(plain, "the body's bottom", side) for side in ("above", "past")]
    body = ""
    for n, ((label, props, line, end), edge, side) in enumerate(cases, 1):
        # The first line below the picture starts at the picture's bottom.
        height = round(edges[edge] + (1 if side == "past" else -1) - end - margin, 2)
        picture = picture_run(anchored_drawing(
            n, column, height, drawing_picture(POSITION_PICTURE[0], column, height),
            across=("margin", 0), down=("margin", 0), wrap=TOP_AND_BOTTOM, dist=(0, 0, 0, 0)),
            props)
        body += position_case(n, f"{label} {side} {edge}", 40, props, line, objects=picture)
    return Doc(
        f"E-raised-below-picture{'' if mode == 15 else f'-{mode}'}",
        "Whether Word puts the first line below a floating picture there when its raised "
        "glyphs end about 1 pt above or past the page's edge or the body's bottom and its "
        "baseline is past that edge: Noto Sans 10 pt raised 20 pt in single lines, superscripts in "
        "lines of exactly 20 pt, and, about the body's bottom only, text not raised; a picture "
        "as wide as the column, wrapped top and bottom, anchored in a paragraph of 40 lines "
        "first on its page, its lines broken by w:br, widow control off, on A4 with a bottom "
        f"margin of {RAISED_BOTTOM / 20:g} pt; in compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
        media=(POSITION_PICTURE,),
        last_section=section(margins=(MARGIN, RAISED_BOTTOM)),
    )


# Batch 19, part C: the space between shaded paragraphs (#823), table borders of several
# strokes (#825), legacy form fields (#826) and space before of a page's first paragraph
# where the paragraph before has space after (#804).


def shading_joined() -> Doc:
    # References on main (E-autospacing, E-autospacing-nohtml, E-para-shading-borders,
    # E-paragraph-units) show Word filling the space between two shaded paragraphs of one
    # indent. Which colour it takes, what an indent, a border, contextual spacing, a table
    # cell, a page break or an unshaded paragraph between them does is open (#823).
    exact = ("exact", 20)
    grey, dark = GREY, DARK_GREY

    def p(label: str, **props) -> str:
        return para(run(label), space=spacing(line=exact), **props)

    def shaded(label: str, fill: str, before: float = 0, after: float = 0, *,
               contextual: bool = False, **props) -> str:
        space = spacing(before=before, after=after, line=exact)
        if contextual:
            space += "<w:contextualSpacing/>"
        return para(run(label), shading=fill, space=space, **props)

    def pair(n: int, upper: dict, lower: dict) -> str:
        return shaded(f"Upper {n:02d}", **upper) + shaded(f"Lower {n:02d}", **lower)

    def of(fill: str, before: float = 0, after: float = 0, **props) -> dict:
        return dict(fill=fill, before=before, after=after, **props)

    cases: list[tuple[str, Callable[[int], str]]] = []

    def two(label: str, upper: dict, lower: dict) -> None:
        cases.append((label, lambda n: pair(n, upper, lower)))

    for first, second, after, before in (
        (grey, dark, 24, 0), (grey, dark, 0, 24), (grey, dark, 12, 24), (grey, dark, 24, 12),
        (grey, dark, 24, 24), (dark, grey, 12, 24), (dark, grey, 24, 12), (dark, grey, 24, 24),
        (grey, grey, 12, 24), (grey, grey, 24, 12),
    ):
        two(f"{first} with {after} pt after, then {second} with {before} pt before",
            of(first, after=after), of(second, before=before))
    # 36 pt is 720 twips.
    for what, upper_ind, lower_ind in (
        ("w:left 36 pt on the lower only", None, {"left": 720}),
        ("w:left 36 pt on the upper only", {"left": 720}, None),
        ("w:left 36 pt on both", {"left": 720}, {"left": 720}),
        ("w:right 36 pt on the lower only", None, {"right": 720}),
        ("w:right 36 pt on the upper only", {"right": 720}, None),
        ("w:firstLine 36 pt on the lower only", None, {"firstLine": 720}),
        ("w:firstLine 36 pt on the upper only", {"firstLine": 720}, None),
    ):
        two(f"12 pt after, 24 pt before; {what}",
            of(grey, after=12, ind=upper_ind), of(dark, before=24, ind=lower_ind))
    two("12 pt after, 24 pt before; a box border on the lower only",
        of(grey, after=12), of(dark, before=24, borders=paragraph_borders(4)))
    two("24 pt after, 12 pt before; w:contextualSpacing on both",
        of(grey, after=24, contextual=True), of(dark, before=12, contextual=True))
    two("24 pt after, 12 pt before; w:contextualSpacing on the upper only",
        of(grey, after=24, contextual=True), of(dark, before=12))
    two("12 pt after, 24 pt before; w:contextualSpacing on the lower only",
        of(grey, after=12), of(dark, before=24, contextual=True))
    for after, before in ((12, 24), (24, 12)):
        cases.append((
            f"in a table cell, {after} pt after, then {before} pt before",
            lambda n, a=after, b=before: table(
                [pair(n, of(grey, after=a), of(dark, before=b))], [TEXT_W]),
        ))
    # In mode 15 Word drops the space before after w:pageBreakBefore. At the start of a
    # section it keeps it below a paragraph without space after (E-space-before-top), but not
    # below one with as much (E-textbox-vml-inline-page-top, case 5).
    page_cases = len(cases) + 1
    cases.append(("24 pt after, then 24 pt before with w:pageBreakBefore",
                  lambda n: pair(n, of(grey, after=24),
                                 of(dark, before=24, page_break_before=True))))
    cases.append(("0 pt after, the upper ending its section (next page), 24 pt before",
                  lambda n: pair(n, of(grey, sect=sect_pr()), of(dark, before=24))))
    cases.append(("12 pt after, an empty unshaded paragraph, 24 pt before",
                  lambda n: shaded(f"Upper {n:02d}", grey, after=12)
                  + para(space=spacing(line=exact))
                  + shaded(f"Lower {n:02d}", dark, before=24)))
    for after, before in ((12, 24), (24, 12)):
        cases.append((
            f"three shaded, each {after} pt after and {before} pt before the next",
            lambda n, a=after, b=before: shaded(f"Upper {n:02d}", grey, after=a)
            + shaded(f"Middle {n:02d}", dark, before=b, after=a)
            + shaded(f"Lower {n:02d}", grey, before=b),
        ))
    # Six cases to a page at most. The first that a break splits starts a page; the second
    # starts where the first ends, on the page its break leaves it.
    body = ""
    on_page = 0
    for n, (label, content) in enumerate(cases, 1):
        new_page = n > 1 and (on_page == 6 or n == page_cases)
        on_page = 1 if new_page else on_page + 1
        body += p(f"Case {n:02d}: {label}", page_break_before=new_page) + content(n)
    return Doc(
        "E-shading-joined",
        "The space between two shaded paragraphs, exact 20 pt lines, D9D9D9 and BFBFBF: which "
        "of 0, 12 and 24 pt of space after and before, with equal fills, start, end and "
        "first-line indents 36 pt apart, a box on the lower, contextual spacing, in a table "
        "cell, across a page break, with an empty unshaded paragraph between and in three in "
        "a row, is filled and in which colour",
        body + p("End of the document."),
    )


# The stroke styles of ST_Border that #825 asks about, and the widths in eighths of a point.
STROKE_STYLES = ("double", "triple", "thinThickSmallGap", "thickThinSmallGap",
                 "thinThickThinSmallGap")
STROKE_SIZES = (4, 12)
STROKE_GRID = [2880, 2880]


def stroked_table(style_name: str, eighths: int, color: str = "000000",
                  sides: dict[str, str] | None = None) -> str:
    """Two rows of two columns, fixed layout, every one of the six borders of this style, width
    and colour, or only those of sides, each of the style that it gives."""
    styles = sides or dict.fromkeys(("top", "left", "bottom", "right", "insideH", "insideV"),
                                    style_name)
    borders = "".join(
        f'<w:{side} w:val="{name}" w:sz="{eighths}" w:space="0" w:color="{color}"/>'
        for side, name in styles.items())
    rows = "".join(
        "<w:tr>" + "".join(
            f'<w:tc><w:tcPr><w:tcW w:w="{width}" w:type="dxa"/></w:tcPr>'
            f"{page_para(run(f'{row} {column}'))}</w:tc>"
            for column, width in zip(("left", "right"), STROKE_GRID)) + "</w:tr>"
        for row in ("Upper", "Lower"))
    grid = "".join(f'<w:gridCol w:w="{width}"/>' for width in STROKE_GRID)
    return (
        f'<w:tbl><w:tblPr><w:tblW w:w="{sum(STROKE_GRID)}" w:type="dxa"/>'
        f"<w:tblBorders>{borders}</w:tblBorders>"
        '<w:tblLayout w:type="fixed"/><w:tblCellMar>'
        '<w:left w:w="108" w:type="dxa"/><w:right w:w="108" w:type="dxa"/>'
        f"</w:tblCellMar></w:tblPr><w:tblGrid>{grid}</w:tblGrid>{rows}</w:tbl>"
    )


def table_border_strokes() -> Doc:
    # Word draws a double table border as two lines and gives it the room of three
    # (E-table-style-header-rows-format case 01); the other styles of several strokes and
    # the vertical borders have no reference (#825).
    cases = [(name, eighths) for name in STROKE_STYLES for eighths in STROKE_SIZES]
    cases.append(("single", 12))
    body = ""
    for n, (name, eighths) in enumerate(cases, 1):
        body += (
            page_para(run(f"Case {n:02d}: all six table borders {name}, w:sz {eighths} "
                          f"({eighths / 8:g} pt)"), page_break_before=n % 6 == 1 and n > 1)
            + stroked_table(name, eighths)
            + page_para(run(f"Between the tables of case {n:02d}; below, single 0.5 pt"))
            + stroked_table("single", 4)
            + page_para(run(f"After case {n:02d}."))
        )
    return Doc(
        "E-table-border-strokes",
        "Table borders of several strokes (double, triple, thinThickSmallGap, "
        "thickThinSmallGap, thinThickThinSmallGap at 0.5 and 1.5 pt, and single 1.5 pt) on "
        "all six sides of a 2 by 2 fixed table, each followed by the same table in single "
        "0.5 pt: the strokes and gaps Word draws and how far text and rows move",
        body + page_para(run("End of the document.")),
    )


def ff_field(n: int, instr: str, data: str, result: str | None = "", *,
             size: float | None = None) -> str:
    """A legacy form field: its w:ffData in the begin mark, then the instruction and, unless
    result is None, the separate mark and the result's text; None leaves both out. Every run
    takes size."""
    props = rpr(size=size)

    def char(kind: str, inner: str = "") -> str:
        end = f">{inner}</w:fldChar>" if inner else "/>"
        return f'<w:r>{props}<w:fldChar w:fldCharType="{kind}"{end}</w:r>'

    ff_data = (f'<w:ffData><w:name w:val="Field{n:02d}"/><w:enabled/>'
               f'<w:calcOnExit w:val="0"/>{data}</w:ffData>')
    out = char("begin", ff_data)
    out += f'<w:r>{props}<w:instrText xml:space="preserve"> {instr} </w:instrText></w:r>'
    if result is not None:
        out += char("separate")
        if result:
            out += run(result, size=size)
    return out + char("end")


def check_box(*, size: int | None = None, default: int | None = 0,
              checked: str | None = None) -> str:
    """A w:checkBox: size in half-points, else w:sizeAuto; checked is "0", "1", "" for
    w:checked without a value or None for none."""
    out = f'<w:size w:val="{size}"/>' if size is not None else "<w:sizeAuto/>"
    if default is not None:
        out += f'<w:default w:val="{default}"/>'
    if checked is not None:
        out += f'<w:checked w:val="{checked}"/>' if checked else "<w:checked/>"
    return f"<w:checkBox>{out}</w:checkBox>"


LIST_ENTRIES = ("Alpha entry", "Bravo entry", "Charlie entry")


def drop_down(*, result: int | None = None, default: int | None = None,
              entries: tuple[str, ...] = LIST_ENTRIES) -> str:
    out = f'<w:result w:val="{result}"/>' if result is not None else ""
    out += f'<w:default w:val="{default}"/>' if default is not None else ""
    out += "".join(f'<w:listEntry w:val="{entry}"/>' for entry in entries)
    return f"<w:ddList>{out}</w:ddList>"


def text_input(default: str | None = None) -> str:
    if default is None:
        return "<w:textInput/>"
    return f'<w:textInput><w:default w:val="{default}"/></w:textInput>'


# What Word writes as the result of an empty text form field.
EMPTY_RESULT = "\u2002" * 5


def form_fields() -> Doc:
    # E-row-break-fields shows an unchecked w:sizeAuto box of 11 pt text and the first entry
    # of a list without w:result; the rest is open (#826). Each case is a label line and the
    # case's line, "Before", the field, "after".
    single, exact = ("auto", 240), ("exact", 12)
    cases: list[tuple[str, Callable[[int], str], float | None, tuple[str, float]]] = []

    def case(label: str, instr: str | None = None, data: str = "",
             result: str | None = "", size: float | None = None,
             line: tuple[str, float] = single) -> None:
        def content(n: int) -> str:
            field_xml = "" if instr is None else ff_field(n, instr, data, result, size=size)
            return run("Before ", size=size) + field_xml + run(" after", size=size)
        cases.append((label, content, size, line))

    box, drop, typed = "FORMCHECKBOX", "FORMDROPDOWN", "FORMTEXT"
    case("no field, 11 pt, single (to compare)")
    case("check box, sizeAuto, default 0", box, check_box())
    case("check box, sizeAuto, default 1", box, check_box(default=1))
    for default in (0, 1):
        for checked, what in (("0", "0"), ("1", "1"), ("", "without a value")):
            case(f"check box, sizeAuto, default {default}, checked {what}", box,
                 check_box(default=default, checked=checked))
    case("check box, sizeAuto, no default, no checked", box, check_box(default=None))
    for size in (8, 20):
        case(f"no field, {size} pt, single (to compare)", size=size)
        case(f"check box, sizeAuto, default 0, {size} pt text", box, check_box(), size=size)
        case(f"check box, sizeAuto, default 0, checked 1, {size} pt text", box,
             check_box(checked="1"), size=size)
    for half in (20, 40):
        case(f"check box, w:size {half} ({half / 2:g} pt), default 0, 11 pt text", box,
             check_box(size=half))
        case(f"check box, w:size {half} ({half / 2:g} pt), default 0, checked 1, 11 pt text", box,
             check_box(size=half, checked="1"))
    case("check box, sizeAuto, default 0, no separate mark, no result", box, check_box(), None)
    case("check box, sizeAuto, default 0, stored result \"kept\"", box, check_box(), "kept")
    case("check box, sizeAuto, default 0, checked 1, stored result \"kept\"", box, check_box(checked="1"), "kept")
    case("no field, 11 pt, exact 12 pt (to compare)", line=exact)
    case("check box, sizeAuto, default 0, exact 12 pt", box, check_box(), line=exact)
    case("check box, w:size 40 (20 pt), default 0, exact 12 pt", box, check_box(size=40), line=exact)
    case("check box, sizeAuto, default 0, 20 pt text, exact 12 pt", box, check_box(),
         size=20, line=exact)
    case("list of Alpha, Bravo, Charlie: no result, no default", drop, drop_down())
    for result in (0, 1, 2):
        case(f"list of three: result {result}", drop, drop_down(result=result))
    case("list of three: default 1, no result", drop, drop_down(default=1))
    case("list of three: default 2, no result", drop, drop_down(default=2))
    case("list of three: default 1, result 0", drop, drop_down(result=0, default=1))
    case("list of three: default 1, result 2", drop, drop_down(result=2, default=1))
    case("list of three: result 1, stored result \"Stored words\"", drop,
         drop_down(result=1), "Stored words")
    case("list of three: no result, stored result \"Stored words\"", drop, drop_down(),
         "Stored words")
    case("list with no entries, no stored result", drop, drop_down(entries=()))
    case("list with no entries, stored result \"Stored words\"", drop,
         drop_down(entries=()), "Stored words")
    case("text input: no default, no separate mark, no result", typed, text_input(), None)
    case("text input: default \"Default words\", no separate mark", typed,
         text_input("Default words"), None)
    case("text input: default \"Default words\", empty result", typed,
         text_input("Default words"))
    case("text input: no default, result of five U+2002", typed, text_input(), EMPTY_RESULT)
    case("text input: default \"Default words\", result of five U+2002", typed,
         text_input("Default words"), EMPTY_RESULT)
    case("text input: no default, result \"Typed words\"", typed, text_input(), "Typed words")
    case("text input: default \"Default words\", result \"Typed words\"", typed,
         text_input("Default words"), "Typed words")
    body = ""
    for n, (label, content, _, line) in enumerate(cases, 1):
        body += (page_para(run(f"Case {n:02d}: {label}"), page_break_before=n % 14 == 1 and n > 1)
                 + para(content(n), space=spacing(line=line)))
    return Doc(
        "E-form-fields",
        "Legacy form fields in a document without protection: check boxes (w:default, "
        "w:checked, w:sizeAuto in 8, 11 and 20 pt text, w:size, with and without a result, in "
        "single and exact 12 pt lines), drop-down lists (w:result, w:default, a differing "
        "stored result, no entries) and text inputs (default text, empty and typed results): "
        "what Word draws, where the text after it starts and how tall the line is",
        body + page_para(run("End of the document.")),
    )


# #804: the space before of the first paragraph of a page, (B, A) pairs of its space before
# and the space after of the paragraph before it, in points.
UNEQUAL_PAIRS = ((24, 12), (12, 24), (24, 0), (24, 24), (36, 10))


def space_before_unequal(mode: int) -> Doc:
    exact = ("exact", 20)

    def p(label: str, before: float = 0, after: float = 0, *, contextual: bool = False,
          **props) -> str:
        space = spacing(before=before, after=after, line=exact)
        if contextual:
            space += "<w:contextualSpacing/>"
        return para(run(label) if label else "", space=space, **props)

    # Each case is (start, B, A, which of the two carries w:contextualSpacing).
    cases = [(start, before, after, None)
             for start in ("section", "empty-0", "empty-A", "pageBreakBefore", "break")
             for before, after in UNEQUAL_PAIRS]
    cases += [(start, 24, 12, side) for start in ("section", "pageBreakBefore")
              for side in ("A", "B")]
    cases += [("flow", before, after, None) for before, after in UNEQUAL_PAIRS]
    body = ""
    for n, (start, before, after, side) in enumerate(cases, 1):
        own = f"Case {n:02d}"
        context = ""
        if side:
            context = f", contextual spacing on the {'upper' if side == 'A' else 'lower'}"
        first = {"contextual": side == "A"}
        second = {"shading": GREY, "contextual": side == "B"}
        if start == "section":
            body += p(f"{own} follows: {after} pt after here{context}", after=after,
                      sect=sect_pr(), **first)
            how = "new section"
        elif start == "empty-0":
            body += (p(f"{own} follows: {after} pt after here, then an empty paragraph",
                       after=after)
                     + p("", sect=sect_pr()))
            how = f"empty section break, {after} pt after above it"
        elif start == "empty-A":
            body += (p(f"{own} follows: 0 pt after here, then an empty paragraph")
                     + p("", after=after, sect=sect_pr()))
            how = f"empty section break with {after} pt after"
        elif start == "pageBreakBefore":
            body += p(f"{own} follows: {after} pt after here{context}", after=after, **first)
            second["page_break_before"] = True
            how = "w:pageBreakBefore"
        elif start == "break":
            body += para(run(f"{own} follows: {after} pt after here, then a page break")
                         + f"<w:r>{PAGE_BREAK}</w:r>", space=spacing(after=after, line=exact))
            how = f"a page break at the end of the one above, {after} pt after"
        else:
            # 33 lines and this one leave 17.9 pt of the body: the next line flows.
            fill = [f"Filler line {k}" for k in range(1, 34)]
            body += (para(lines(fill), page_break_before=True, widow_control=False,
                          space=spacing(line=exact))
                     + p(f"{own} follows: {after} pt after here", after=after))
            how = "flows to a new page"
        if start in ("section", "pageBreakBefore"):
            how += f", {after} pt after above{context}"
        elif start == "flow":
            how += f", {after} pt after above"
        body += p(f"{own}: {before} pt before; {how}", before=before, **second)
    return Doc(
        f"E-space-before-unequal{'' if mode == 15 else f'-{mode}'}",
        "Space before B of a page's first paragraph where the paragraph before has A after: "
        "(B, A) of (24, 12), (12, 24), (24, 0), (24, 24), (36, 10) after a section break, an "
        "empty section paragraph, w:pageBreakBefore, a page break at the end of the paragraph "
        "before and a flow, and (24, 12) with contextual spacing; the first line is shaded, exact 20 pt; in compatibility mode "
        f"{mode}",
        body + p("End of the document."),
        mode=mode,
    )


# #833: automatic spacing above and below a paragraph at the edges of a document, a section,
# a page, a table cell, a text box, a header and a list.
def autospacing_first(mode: int) -> Doc:
    # E-autospacing settles automatic spacing between two paragraphs in mode 15. In
    # business/letter-cfo-controller-alert.docx, mode 14, Word's reference has no space
    # above the document's first paragraph, which has w:beforeAutospacing (#833).
    exact = ("exact", 20)
    auto, control = "automatic spacing", "0/0 (control)"

    def plain(value: str, **props) -> str:
        return para(run(value), space=spacing(before=0, after=0, line=exact), **props)

    def p(value: str, kind: str = auto, **props) -> str:
        """A paragraph under test: 100 twips and automatic spacing before and after, or
        explicit 0 for a control; shaded."""
        if kind == control:
            space = spacing(before=0, after=0, line=exact)
        else:
            space = spacing(before=5, after=5, line=exact, before_auto=True, after_auto=True)
        return para(run(value), shading=GREY, space=space, **props)

    def case(n: int, place: str, kind: str = auto, **props) -> str:
        return p(f"Case {n:02d}: {place}, {kind}", kind, **props)

    def both(n: int, place: str, **props) -> list[str]:
        """The case and, numbered after it, its control."""
        return [case(n, place, auto, **props), case(n + 1, place, control, **props)]

    def reference(n: int) -> str:
        return plain(f"Reference line after case {n:02d}")

    body = case(1, "first paragraph of the document") + plain(
        "Reference line after case 01", sect=section())
    # The w:sectPr that ends a section says how that section starts.
    for n, place, kind, start in (
        (2, "first paragraph of a section on a new page", auto, None),
        (3, "first paragraph of a section on a new page", control, None),
        (4, "first paragraph of a continuous section", auto, "continuous"),
        (5, "first paragraph of a continuous section", control, "continuous"),
    ):
        body += case(n, place, kind) + plain(f"Reference line after case {n:02d}",
                                             sect=section(kind=start))
    for n, kind in ((6, auto), (7, control)):
        body += (plain(f"Reference line before case {n:02d}", page_break_before=n == 6)
                 + para(page_break_run(), space=spacing(before=0, after=0, line=exact))
                 + case(n, "after a paragraph that holds only a page break", kind)
                 + reference(n))
    for n, content in enumerate(both(8, "with w:pageBreakBefore", page_break_before=True), 8):
        body += content + reference(n)
    for n, content in enumerate(both(10, "flows to a new page"), 10):
        # 34 lines of 20 pt leave 17.9 pt of the body: the next line flows.
        fill = [f"Filler line {k} before case {n:02d}" for k in range(1, 35)]
        body += (para(lines(fill), page_break_before=True, widow_control=False,
                      space=spacing(before=0, after=0, line=exact))
                 + content + reference(n))

    def one_cell(content: str) -> str:
        return table([content], [TEXT_W])

    cells: list[Callable[[int, str], str]] = [
        lambda n, kind: case(n, "first paragraph of a table cell", kind)
        + plain(f"Second paragraph of the cell of case {n:02d}"),
        lambda n, kind: plain(f"First paragraph of the cell of case {n:02d}")
        + case(n, "last paragraph of a table cell", kind),
        lambda n, kind: case(n, "alone in a table cell", kind),
        lambda n, kind: case(n, "first of two in a table cell", kind)
        + case(n, "second of two in a table cell", kind),
    ]
    n = 12
    for content in cells:
        for kind in (auto, control):
            body += (plain(f"Reference line above case {n:02d}",
                           page_break_before=n in (12, 16))
                     + one_cell(content(n, kind)))
            n += 1
    body += plain("Reference line after case 19")
    # Inline text boxes of 432 x 100 pt with a 0.5 pt outline: the first paragraph in a box
    # anchored at the top, the last in one anchored at the bottom.
    for n, place, kind, anchor in (
        (20, "first paragraph of a text box", auto, "t"),
        (21, "first paragraph of a text box", control, "t"),
        (22, "last paragraph of a text box", auto, "b"),
        (23, "last paragraph of a text box", control, "b"),
    ):
        inside = case(n, place, kind)
        other = plain(f"Another line of the box of case {n:02d}")
        inside = inside + other if anchor == "t" else other + inside
        body += (plain(f"Reference line above case {n:02d}", page_break_before=n == 20)
                 + para(inline_box(n, 432, 100, inside, anchor=anchor)))
    body += plain("Reference line after case 23")
    for n, kind, around in ((24, auto, control), (25, auto, auto), (26, control, control)):
        neighbours = "automatic spacing" if around == auto else "0/0"
        body += plain(f"Reference line above case {n:02d}", page_break_before=n == 24)
        body += p(f"Paragraph before the list of case {n:02d}, {neighbours}", around)
        body += "".join(
            p(f"Case {n:02d}: list item {k} of 3, {kind}", kind, list_item=(1, 0))
            for k in range(1, 4))
        body += p(f"Paragraph after the list of case {n:02d}, {neighbours}", around)
    body += plain("Reference line after case 26", sect=section())
    # A header starts 35.4 pt from the top edge of a page with a top margin of 72 pt; each
    # of these, of two or three lines of 20 pt, is taller than the margin, so the body line
    # below it shows the header's height.
    headers, refs = [], []
    for n, place, kind, last in (
        (27, "first paragraph of a header", auto, False),
        (28, "first paragraph of a header", control, False),
        (29, "last paragraph of a header taller than its margin", auto, True),
        (30, "last paragraph of a header taller than its margin", control, True),
    ):
        tested = case(n, place, kind)
        if last:
            content = (plain(f"Header line 1 of case {n:02d}")
                       + plain(f"Header line 2 of case {n:02d}") + tested)
        else:
            content = tested + plain(f"Header line after case {n:02d}")
        name = f"header{len(headers) + 1}.xml"
        headers.append(header_part(name, content))
        refs.append((("headerReference", "default", name),))
    for n, ref in zip((27, 28, 29), refs):
        body += plain(f"Body line under the header of case {n:02d}", sect=section(refs=ref))
    body += plain("Body line under the header of case 30")
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-autospacing-first{suffix}",
        "Automatic spacing before and after at the edges of the document, sections, pages, "
        "table cells, text boxes and headers, and around list items, each beside a 0/0 "
        f"control but the document's start; in compatibility mode {mode}",
        body,
        mode=mode,
        numbering=abstract_num(0, "5A0E0001",
                               [level(0, "decimal", "%1.", left=720, hanging=360)])
        + num(1, 0),
        headers=tuple(headers),
        last_section=section(refs=refs[3]),
    )


# Batch 19 (#790, #791, #792, #795, #820, #803, #723, #806).
def props_of(font: str | None = None, size: float | None = None) -> str:
    """The children of a run's w:rPr with this font and size ("" for neither)."""
    return rpr(font, size).removeprefix("<w:rPr>").removesuffix("</w:rPr>")


def labelled_case(n: int, label: str, **props) -> str:
    """A paragraph holding only Case n's label, kept on the page of what follows it."""
    return para(run(f"Case {n:02d}: {label}"), keep_next=True, **props)


# A decimal tab stop in a table cell (#790). In Word's reference of
# tests/corpus/generated/invoice-en-decimal, a number after a tab character in such a cell
# starts at the stop. The cells are 200 pt wide, the stops at 100 pt, at 60 and 150 pt, or
# (right) at 150 pt.
DECIMAL_CELL = 4000
DECIMAL_STOPS = {
    "decimal": ("a decimal stop at 100 pt", [("decimal", 2000)]),
    "two": ("decimal stops at 60 and 150 pt", [("decimal", 1200), ("decimal", 3000)]),
    "center": ("a centre stop at 100 pt", [("center", 2000)]),
    "right": ("a right stop at 150 pt", [("right", 3000)]),
}
DECIMAL_CASES = [
    # (in a cell, the stops, the paragraph's text, a tab character for each TAB)
    *((True, "decimal", value) for value in (
        "1,234.50", TAB + "1,234.50", "7", TAB + "7", "12,345.678", TAB + "12,345.678",
        TAB + "85", TAB + "no digits", "1.50" + TAB + "22.75", "Total" + TAB + "1,234.50",
        "The amount due this month" + TAB + "1,234.50", TAB + TAB + "1,234.50")),
    *((True, "two", value) for value in (
        "1.5", TAB + "1.5", "1.5" + TAB + "22.75", TAB + "1.5" + TAB + "22.75",
        TAB + TAB + "22.75")),
    *((True, kind, value) for kind in ("center", "right") for value in (
        "1,234.50", TAB + "1,234.50", "Total" + TAB + "1,234.50")),
    *((False, "decimal", value) for value in (
        "1,234.50", TAB + "1,234.50", "1.50" + TAB + "22.75", "Total" + TAB + "1,234.50")),
]


def tab_decimal_cell() -> Doc:
    body = ""
    for n, (in_cell, kind, value) in enumerate(DECIMAL_CASES, 1):
        said, stops = DECIMAL_STOPS[kind]
        where = f"in a cell of {DECIMAL_CELL / 20:g} pt" if in_cell else "in the body"
        label = f'{where}, {said}: "{value.replace(TAB, "[tab]")}"'
        line = para(solidus_run(value, ""), tabs=stops)
        body += labelled_case(n, label, space=spacing(before=6))
        if in_cell:
            body += rule_table([[cell(line, width(DECIMAL_CELL, "dxa"))]], [DECIMAL_CELL],
                               tbl_w=(DECIMAL_CELL, "dxa"), fixed=True)
        else:
            body += line
    return Doc(
        "E-tab-decimal-cell",
        "Where Word puts the text of a table cell with a decimal, centre or right tab stop: "
        "numbers of several lengths without a tab character and after one, text without "
        "digits, text before the tab character, two tabs and two decimal stops; and the first "
        "cases outside a table",
        body + para(run("End of the document.")),
    )


# Where a tab character goes in a cell with a single decimal stop (#923). Word's references
# disagree: at the next default stop in E-tab-decimal-cell (stop at 100 pt, the cell's text
# 189.2 pt wide), at the decimal stop itself in generated/invoice-en-decimal (stop at 65 pt,
# text 104.2 pt wide). They differ in the distance to the next default stop, in the width of
# the cell, in font and column, and in how the stop falls on the printer's dots (600 to the
# inch): 65 pt rounds up, 100 pt down. Each group varies one of these. A case is a row of a
# table: the cell asked, and its label beside it.
WIDE_CELL, NARROW_CELL = 4000, 2300
CELL_SIDES = 216
PLACE_NUMBER, PLACE_SHORT = "5,582.50", "412.80"
# How far before the default stop at 108 pt the decimal stop stands, in points.
PLACE_DISTANCES = (1, 2, 4, 6, 7, 7.2, 7.5, 8, 10, 12, 18, 24, 35)
# The widths of the cell's text about those at which a number that starts at the stop or at the
# default stop at 72 or 108 pt still fits, none within 0.4 pt of such a width.
PLACE_WIDTHS = (95, 100.5, 104.2, 107.5, 108.5, 120, 142, 145, 189.2)


def tab_decimal_place(mode: int = 15) -> Doc:
    n = 0

    def pair(label: str, size: int, content: str, first: bool = True) -> tuple[int, bool, list]:
        nonlocal n
        n += 1
        asked = cell(content, width(size, "dxa"))
        said = cell(para(run(f"Case {n:02d}: {label}")), width(TEXT_W - size, "dxa"))
        return size, first, [asked, said] if first else [said, asked]

    def tabbed(value: str, stop: int, half_points: int | None = None, **props) -> str:
        font = (f'<w:rFonts {LIBERATION_FONTS}/><w:sz w:val="{half_points}"/>'
                f'<w:szCs w:val="{half_points}"/>') if half_points else ""
        return para(solidus_run(value, font), tabs=[("decimal", stop)], mark=font or None, **props)

    def tables(rows: list[tuple[int, bool, list]]) -> str:
        body = ""
        for (size, first), group in itertools.groupby(rows, key=lambda row: row[:2]):
            grid = [size, TEXT_W - size]
            body += rule_table([row for _, _, row in group], grid if first else grid[::-1],
                               tbl_w=(TEXT_W, "dxa"), fixed=True) + para()
        return body

    rows = [pair(f"stop {distance:g} pt before 108", WIDE_CELL,
                 tabbed(TAB + "1,234.50", twips(108 - distance)))
            for distance in PLACE_DISTANCES]
    for room in PLACE_WIDTHS:
        for stop in (65, 64):
            for value in (PLACE_NUMBER, PLACE_SHORT):
                rows.append(pair(f"room {room:g} pt, stop at {stop} pt, [tab]{value}",
                                 twips(room) + CELL_SIDES, tabbed(TAB + value, twips(stop), 18)))
    for first in (True, False):
        # Numbers of about one width (35 and 33.6 pt), which fit from 65 pt but not from 72.
        for half_points, value in ((18, PLACE_NUMBER), (22, PLACE_SHORT)):
            rows.append(pair(f"{'first' if first else 'second'} column, {half_points / 2:g} pt, "
                             f"stop at 65 pt, [tab]{value}", NARROW_CELL,
                             tabbed(TAB + value, 1300, half_points), first))
    for before, value in (("Total", PLACE_NUMBER), ("1.50", "22.75")):
        rows.append(pair(f"{before}[tab]{value}, stop at 65 pt", NARROW_CELL,
                         tabbed(before + TAB + value, 1300, 18)))
    # One twip is 0.42 dots, so that rounding changes the place every two or three twips.
    for size, middle, value, half_points in ((NARROW_CELL, 1300, PLACE_NUMBER, 18),
                                             (WIDE_CELL, 2000, "1,234.50", None)):
        for stop in range(middle - 6, middle + 7):
            rows.append(pair(f"stop at {stop} twips", size,
                             tabbed(TAB + value, stop, half_points)))

    # Without a tab character, the stop at 100 pt.
    amount, stops = "1,234.50", [("decimal", 2000)]

    def aligned(label: str, content: str = "", **props) -> tuple[int, bool, list]:
        return pair(f"no tab, {label}", WIDE_CELL,
                    para(content or run(amount), **{"tabs": stops, **props}))

    rows += [aligned(f"aligned {jc}", jc=jc) for jc in ("center", "right", "both")]
    rows += [
        aligned("two lines by a line break", run(amount) + line_break_run() + run("7.5")),
        aligned("lines by wrapping", run(f"Amounts of 12.50 and of {amount} that are to be paid "
                                         "within thirty days of the notice")),
        aligned("a list label", list_item=(1, 0)),
        aligned("left indent 36 pt, hanging 18 pt", ind={"left": 720, "hanging": 360}),
        aligned("a left stop at 40 pt before it", tabs=[("left", 800), *stops]),
        aligned("a dot leader", tabs=[("decimal", 2000, "dot")]),
        aligned("a stop at 220 pt, past the cell's edge", tabs=[("decimal", 4400)]),
    ]
    body = tables(rows)
    n += 1
    fitted = para(run(amount), tabs=stops)
    body += (labelled_case(n, "no tab, a table fitted to its content")
             + rule_table([[cell(fitted), cell(para(run("beside")))]], [TEXT_W // 2] * 2)
             + para())
    n += 1
    body += labelled_case(n, "no tab, in a text box") + para(
        inline_box(n, 216, 36, fitted))
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-tab-decimal-place{suffix}",
        "Where a tab character goes in a table cell whose paragraph has a single decimal tab "
        "stop: the stop at several distances before the next default stop, cells of several "
        "widths, the first and the second column, two sizes, text before the tab, and stops "
        "one twip apart; and which paragraphs without a tab character Word aligns at the "
        "stop: other alignments, several lines, a list label, a hanging indent, a second "
        "stop, a leader, a stop past the cell's edge, a fitted table and a text box; in "
        f"compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
        numbering=(abstract_num(0, "5C3A0923", [level(0, "decimal", "%1.", left=360, hanging=360)])
                   + num(1, 0)),
    )


# A break at the start of a paragraph (#791). In Word's references of
# tests/corpus/business/form-gsa-pacs-series-form and report-hhs-usability-test-plan, a list
# label and a first-line indent go to the line after a leading page break. Lines are of
# exact 12 pt, so that a page holds 58; a case at a page's top follows a filler of 58 lines,
# one in its middle a filler of 20.
BREAK_KINDS = {
    # (what the label says, has a list label, w:ind)
    "list": ("list item", True, None),
    "first": ("first-line indent 36 pt", False, {"firstLine": 720}),
    "list-first": ("list item, first-line indent 36 pt", True, {"left": 0, "firstLine": 720}),
    "hanging": ("hanging indent 36 pt", False, {"left": 720, "hanging": 720}),
    "plain": ("no label or indent", False, None),
}
PAGE_BREAK = '<w:br w:type="page"/>'
BREAKS = {
    # what the label says: the runs before the text, and what the text's run starts with
    "one": ("a page break in its own run", f"<w:r>{PAGE_BREAK}</w:r>", ""),
    "same": ("a page break in the text's run", "", PAGE_BREAK),
    "two": ("two page breaks", f"<w:r>{PAGE_BREAK}</w:r>" * 2, ""),
    "three": ("three page breaks", f"<w:r>{PAGE_BREAK}</w:r>" * 3, ""),
    "column": ("a column break", '<w:r><w:br w:type="column"/></w:r>', ""),
    "line": ("a w:br without a type", "<w:r><w:br/></w:r>", ""),
    "spaces": ("4 spaces, then a page break", f"{run('    ')}<w:r>{PAGE_BREAK}</w:r>", ""),
}
BREAK_CASES = [
    # (kind, breaks, space before in pt, place)
    *((kind, brk, 12, "") for kind in ("list", "first", "plain") for brk in BREAKS),
    *((kind, brk, 12, "") for kind in ("list-first", "hanging") for brk in ("one", "two")),
    *((kind, "one", 24, place) for kind in ("list", "plain")
      for place in ("middle", "top", "after")),
]
BREAK_MIDDLE_LINES = 20
BREAK_PLACES = {"": "", "middle": ", mid-page",
                "top": ", at a page top",
                "after": ", after 10 pt of space"}


def list_break_first(mode: int) -> Doc:
    definitions, instances, body = [], [], ""
    for n, (kind, brk, before, place) in enumerate(BREAK_CASES, 1):
        said, listed, ind = BREAK_KINDS[kind]
        break_said, runs, lead = BREAKS[brk]
        label = f"Case {n:02d}: {said}, {before} pt before, {break_said}{BREAK_PLACES[place]}"
        list_item = None
        if listed:
            number = len(instances) + 1
            definitions.append(abstract_num(number - 1, f"5C3B19{number:02X}", [level(
                0, "decimal", "%1.", left=720, hanging=360)]))
            instances.append(num(number, number - 1))
            list_item = (number, 0)
        if place == "top":
            # The label's page is full: the case's paragraph starts the next one.
            body += filler(LINES_PER_PAGE, label, page_break_before=True)
        elif place == "middle":
            body += filler(BREAK_MIDDLE_LINES, label)
        elif place == "after":
            body += page_para(run(label), space=spacing(after=10, line=("exact", 12)))
        else:
            body += page_para(run(label))
        content = (f"{runs}<w:r>{lead}{text(f'Text after the break of case {n:02d}.')}"
                   f"<w:br/>{text(f'Second line of case {n:02d}.')}</w:r>")
        body += page_para(content, list_item=list_item, ind=ind,
                          space=spacing(before=before, line=("exact", 12)))
        body += page_para(run(f"After case {n:02d}."))
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-list-break-first{suffix}",
        "Where Word puts the list label, the first-line or hanging indent and the space before "
        "of a paragraph that begins with one, two or three page breaks, a column break, a w:br "
        "without a type or spaces and a page break, beside paragraphs without label or indent, "
        "in the middle and at the top of a page and after 10 pt of space after; in "
        f"compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
        numbering="".join(definitions) + "".join(instances),
    )


# A cell's paragraph cut by the end of a page (#792). Word's reference of
# tests/corpus/business/contract-hhs-teaming-agreement (mode 14) cuts a cell's paragraph of
# two lines after its first; E-table-autofit-15 case 11 (mode 15) keeps a row of two lines
# together. Lines are of exact 12 pt and a page's text is 697.9 pt tall: after 57 lines
# 13.9 pt are left, after 55 lines 37.9 pt, so that with the table's 0.5 pt top border one
# line or three fit.
CELL_WIDOW_ROOM = {57: "1 line fits", 55: "3 lines fit"}
CELL_WIDOW_CASES = [
    # (what the label says, the paragraphs' line counts, their properties, filler lines)
    ("4 lines", (4,), {}, 57),
    ("4 lines", (4,), {}, 55),
    ("2 lines", (2,), {}, 57),
    ("4 lines, w:keepLines", (4,), {"keep_lines": True}, 57),
    ("4 lines, w:keepLines", (4,), {"keep_lines": True}, 55),
    ("2 lines, w:keepLines", (2,), {"keep_lines": True}, 57),
    ("2 and 2 lines, the first w:keepNext", (2, 2), {"keep_next": True}, 55),
    ("4 lines, widow control off", (4,), {"widow_control": False}, 57),
    ("4 lines, widow control off", (4,), {"widow_control": False}, 55),
    ("2 lines, widow control off", (2,), {"widow_control": False}, 57),
]


def cell_widow(mode: int) -> Doc:
    body, n = "", 0
    for in_cell in (True, False):
        for said, counts, props, count in CELL_WIDOW_CASES:
            n += 1
            where = "in a cell" if in_cell else "in the body"
            label = f"Case {n:02d}: {where}, {said}; {CELL_WIDOW_ROOM[count]}"
            paragraphs = ""
            for k, lines_ in enumerate(counts, 1):
                values = [f"Case {n:02d} paragraph {k} line {i}" for i in range(1, lines_ + 1)]
                # w:keepNext is the first paragraph's alone.
                own = {key: value for key, value in props.items()
                       if key != "keep_next" or k == 1}
                paragraphs += page_para(lines(values), **own)
            body += filler(count, label, page_break_before=True)
            if in_cell:
                body += rule_table([[cell(paragraphs, width(TEXT_W, "dxa"))]], [TEXT_W],
                                   tbl_w=(TEXT_W, "dxa"), fixed=True)
            else:
                body += paragraphs
            body += page_para(run(f"After case {n:02d}."))
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-cell-widow{suffix}",
        "Where Word cuts a table cell's paragraph at the end of a page: paragraphs of 4 and 2 "
        "lines of which 1 or 3 lines fit, with widow control, without it, with w:keepLines and "
        "two kept together by w:keepNext, and the same in the body; lines of exact 12 pt; in "
        f"compatibility mode {mode}",
        body,
        mode=mode,
    )


# Paragraphs of a cell kept with the next one at a page's end (#919). In E-cell-widow case 07
# Word moves a row of two paragraphs of 2 lines whole when 3 lines fit: it does not show
# whether it keeps the row together or only the lines about the paragraphs' border. In the last
# two cases the row fits and the row below it does not: does it wait for that one?
CELL_KEEP_CASES = [
    # (the line counts of each cell's paragraphs, those with w:keepNext as (cell, paragraph),
    # both from 1, the lines that fit)
    ([(4, 4)], [(1, 1)], 5), ([(4, 4)], [(1, 1)], 3), ([(4, 4)], [], 5),
    ([(2, 2, 2)], [(1, 1), (1, 2)], 5), ([(3, 2, 2)], [(1, 2)], 4), ([(3, 2, 2)], [(1, 2)], 6),
    ([(4, 4), (8,)], [(1, 1)], 5), ([(8,), (4, 4)], [(2, 1)], 5),
    ([(2, 2)], [(1, 2)], 3), ([(6, 58)], [(1, 1)], 7), ([(6, 58)], [(1, 1)], 5),
    ([(60, 4)], [(1, 1)], 20), ([(2, 2)], [(1, 1)], 4), ([(2, 2)], [(1, 2)], 4),
]


def cell_keep_next(mode: int) -> Doc:
    body = ""
    for n, (counts, kept, room) in enumerate(CELL_KEEP_CASES, 1):
        said = " beside ".join(" + ".join(str(k) for k in cell_) for cell_ in counts)
        which = ", ".join(f"paragraph {k} of cell {c}" for c, k in kept) or "none"
        cells = []
        for c, lines_ in enumerate(counts, 1):
            paragraphs = "".join(
                page_para(lines([f"C{n:02d} cell {c} par {k} line {i}"
                                 for i in range(1, count + 1)]), keep_next=(c, k) in kept)
                for k, count in enumerate(lines_, 1))
            cells.append(cell(paragraphs, width(TEXT_W // len(counts), "dxa")))
        body += filler(LINES_PER_PAGE - room, f"Case {n:02d}: {said} lines, w:keepNext on "
                       f"{which}; {room} lines fit", page_break_before=True)
        below = [cell(page_para(run(f"C{n:02d} the row below")),
                      width(TEXT_W // len(counts), "dxa")) for _ in counts]
        body += rule_table([cells, below], [TEXT_W // len(counts)] * len(counts),
                           tbl_w=(TEXT_W, "dxa"), fixed=True)
        body += page_para(run(f"After case {n:02d}."))
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-cell-keep-next{suffix}",
        "Where Word cuts a table row at the end of a page when a paragraph of a cell is kept "
        "with the next one (w:keepNext): two and three paragraphs, some of them kept, in one "
        "cell and beside another, the last one of a cell, rows taller than a page, and rows "
        "that fit where the row below them does not; lines of exact 12 pt; in compatibility "
        f"mode {mode}",
        body,
        mode=mode,
    )


# Multiple line spacing on a line with an inline picture (#795). In Word's reference of
# tests/corpus/business/form-gsa-dira-dias-template, 1.15 lines do not grow a picture's part
# of its line by 1.15. Calibri 11 pt, pictures lower and taller than its line.
MULTIPLE_LINES = (192, 240, 276, 480, 720)
MULTIPLE_PICTURES = (("image1.png", 12, 6), ("image2.png", 40, 60))
MULTIPLE_MEDIA = (("image1.png", grey_png(24, 12, 96)), ("image2.png", grey_png(80, 120, 160)))


def line_multiple_picture(mode: int, no_leading: bool = False) -> Doc:
    body, n = "", 0
    for in_cell in (False, True):
        for value in MULTIPLE_LINES:
            contents = [("only text", None, False)]
            contents += [(f"a picture {height} pt tall {'beside text' if beside else 'alone'}",
                          (name, w, height), beside)
                         for name, w, height in MULTIPLE_PICTURES for beside in (False, True)]
            for said, picture, beside in contents:
                n += 1
                where = "in a cell" if in_cell else "in the body"
                label = f"{where}, w:line {value} auto ({value / 240:g} lines), {said}"
                if picture is None:
                    content = run("Text alone")
                else:
                    name, w, height = picture
                    content = picture_run(inline_drawing(n, w, height,
                                                         drawing_picture(name, w, height)))
                    if beside:
                        content = run("Text ") + content + run(" text")
                line = para(content, space=spacing(line=("auto", value)), keep_next=True)
                body += labelled_case(n, label)
                if in_cell:
                    body += rule_table([[cell(line, width(TEXT_W // 2, "dxa"))]], [TEXT_W // 2],
                                       tbl_w=(TEXT_W // 2, "dxa"), fixed=True)
                else:
                    body += line
                body += para(run(f"After case {n:02d}."))
    suffix = ("-noleading" if no_leading else "") + ("" if mode == 15 else f"-{mode}")
    return Doc(
        f"E-line-multiple-picture{suffix}",
        "How tall Word makes a line with an inline picture 6 or 60 pt tall, alone and beside "
        "text of Calibri 11 pt, in paragraphs of 0.8, 1, 1.15, 2 and 3 lines, in the body and "
        f"in a table cell; label lines in single spacing; in compatibility mode {mode}"
        + (" with the w:compat option noLeading" if no_leading else ""),
        body + para(run("End of the document.")),
        mode=mode,
        compat_flags=("noLeading",) if no_leading else (),
        media=MULTIPLE_MEDIA,
    )


# A line's gap above an inline object (#820). In Word's reference of
# E-textbox-vml-inline-shapes a text box alone gives a line of Times New Roman its height
# above the baseline, without the font's line gap.
GAP_FONTS = ("Times New Roman", "Arial", "Calibri", "Noto Sans")
# (font, its size, the objects' height in points): objects 60 pt tall, far above the text, and
# objects that end between the text's ascent and that ascent and the line gap, where the text
# and its gap together may still make the line. At 40 pt the ascent, without the gap and with
# it, is 35.64 and 37.34 pt in Times New Roman, 36.21 and 37.52 pt in Arial (the metrics of
# Liberation Serif and Sans); Carlito and Noto Sans have no gap.
GAP_SIZES = [
    *((font, size, 60) for font in GAP_FONTS for size in (11, 20)),
    ("Times New Roman", 40, 36.5), ("Arial", 40, 36.75),
]
GAP_OBJECTS = {
    "text": "text only (to compare)",
    "picture": "an inline picture",
    "drawingml": "an inline DrawingML text box",
    "vml": "an inline VML text box",
}
GAP_PICTURE = ("image1.png", grey_png(80, 120, 160))


def line_gap_object() -> Doc:
    body, n, first_vml = "", 0, True
    box_text = para(run("Box"))
    for font, size, height in GAP_SIZES:
        props = props_of(font, size)
        for kind, said in GAP_OBJECTS.items():
            for beside in ((False,) if kind == "text" else (False, True)):
                n += 1
                label = f"{font} {size} pt, {said}"
                if kind != "text":
                    label += f" {height:g} pt tall, {'beside text' if beside else 'alone'}"
                if kind == "picture":
                    obj = picture_run(inline_drawing(
                        n, 40, height, drawing_picture(GAP_PICTURE[0], 40, height)), props)
                elif kind == "drawingml":
                    obj = shape_run(inline_drawing(n, 60, height,
                                                   wps_shape(60, height, box_text)), props)
                elif kind == "vml":
                    obj = vml_box(f"t{n}", f"width:60pt;height:{height:g}pt", box_text,
                                  first=first_vml).replace(
                        "<w:r>", f"<w:r><w:rPr>{props}</w:rPr>", 1)
                    first_vml = False
                else:
                    obj = run("Hxg", font, size)
                content = obj
                if beside:
                    content = run("Hxg ", font, size) + obj + run(" Hxg", font, size)
                body += (labelled_case(n, label)
                         + para(content, mark=props, keep_next=True)
                         + para(run(f"After case {n:02d}.")))
    return Doc(
        "E-line-gap-object",
        "How tall Word makes a line of Times New Roman, Arial, Calibri or Noto Sans at 11 and "
        "20 pt that holds an inline picture, DrawingML text box or VML text box 60 pt tall, "
        "alone and beside text, between lines of Calibri 11 pt, and of the first two at 40 "
        "pt with objects that end between the text's ascent and that ascent and the line gap",
        body + para(run("End of the document.")),
        media=(GAP_PICTURE,),
    )


# The width of a horizontal rule in a table cell (#803). Word's reference of E-rule-hmerge
# shows rules without a share wider than their cells. The tables stand 144 pt from the
# margin, so that a rule as wide as the page's text column, centred on a cell, differs from
# one aligned with the column.
RULE_WIDTHS = [
    # (what the label says, the style, further attributes)
    ("no width", "width:0;height:1.5pt", ""),
    ("o:hrpct 500", "width:0;height:1.5pt", ' o:hrpct="500"'),
    ("o:hrpct 250", "width:0;height:1.5pt", ' o:hrpct="250"'),
    ("a width of 60 pt", "width:60pt;height:1.5pt", ""),
    ("a width of 300 pt", "width:300pt;height:1.5pt", ""),
]
RULE_ALIGNS = (("left", "left"), ("centre", "center"), ("right", "right"))
RULE_INDENT = 2880
# The cell of #785's form, 200 pt, and the long text beside the autofit table's rule.
RULE_CELL = 4000
RULE_LONG_TEXT = ("A long text that takes as much of the table as autofit will give it, so that "
                  "the column of the rule keeps only the room its own content asks for.")


def aligned_rule(n: int, rule_width: int, align: str) -> str:
    """A paragraph with Case n's rule: RULE_WIDTHS[rule_width] with o:hralign align."""
    _, style, extra = RULE_WIDTHS[rule_width]
    xml = vml_rule(f"_x0000_i{1024 + n}", style, extra)
    return para(xml.replace('o:hralign="center"', f'o:hralign="{align}"'))


def cell_table(content: str, size: int, ind: int | None) -> str:
    """A one-cell table size twips wide, ind twips from the margin."""
    return rule_table([[cell(content, width(size, "dxa"))]], [size], tbl_w=(size, "dxa"),
                      fixed=True, ind=ind)


def rule_cell_width() -> Doc:
    n = 0

    def case(where: str, rule_width: int, align: tuple[str, str], size: int | None,
             outer: bool = False) -> str:
        nonlocal n
        n += 1
        label = f"{where}, {RULE_WIDTHS[rule_width][0]}, aligned {align[0]}"
        rule = aligned_rule(n, rule_width, align[1])
        if size is None:
            content = rule
        elif outer:
            content = cell_table(cell_table(rule, size, None) + para(), 6000, RULE_INDENT)
        else:
            content = cell_table(rule, size, RULE_INDENT)
        return labelled_case(n, label) + content + para(run(f"After case {n:02d}."))

    body = ""
    for align in RULE_ALIGNS:
        for i in range(len(RULE_WIDTHS)):
            body += case("in the body", i, align, None)
    for size in (2000, 5000):
        for align in RULE_ALIGNS:
            for i in range(len(RULE_WIDTHS)):
                body += case(f"in a cell of {size / 20:g} pt", i, align, size)
    for size in (2000, 5000):
        for i in range(len(RULE_WIDTHS)):
            body += case(f"in a cell of {size / 20:g} pt nested in one of 300 pt", i,
                         RULE_ALIGNS[1], size, outer=True)
    for align in (RULE_ALIGNS[0], RULE_ALIGNS[2]):
        body += case("in a cell of 100 pt nested in one of 300 pt", 0, align, 2000, outer=True)
    # The last section's page: the cases of its header.
    body += para(run("The cases below this line stand in the header of the next page."),
                 sect=section())
    header = ""
    for size in (2000, 5000):
        for i in range(len(RULE_WIDTHS)):
            header += case(f"in the header, a cell of {size / 20:g} pt", i, RULE_ALIGNS[1], size)

    # The forms of #785 that the cases above leave open, each in a row with "Text of the cell"
    # after the rule. A section without header references takes over the previous one's, so
    # these sections name an empty header.
    def form(label: str, build, **props) -> tuple[str, str]:
        nonlocal n
        n += 1
        return (labelled_case(n, label, **props),
                build(n) + para(run(f"After case {n:02d}.")))

    def the_rule(k: int, style: str = "width:0;height:1.5pt", extra: str = "",
                 align: str = "center", **props) -> str:
        xml = vml_rule(f"_x0000_i{1024 + k}", style, extra)
        return para(xml.replace('o:hralign="center"', f'o:hralign="{align}"'), **props)

    after_rule = para(run("Text of the cell"))

    def in_cell(size: int = RULE_CELL, ind: int | None = RULE_INDENT, **rule):
        return lambda k: cell_table(the_rule(k, **rule) + after_rule, size, ind)

    half = ' o:hrpct="500"'
    cell_200 = f"in a cell of {RULE_CELL / 20:g} pt"
    forms = [
        form(f"{cell_200}, no width, aligned {name}", in_cell(align=align))
        for name, align in (RULE_ALIGNS[1], RULE_ALIGNS[0], RULE_ALIGNS[2])
    ] + [
        form(f"{cell_200}, o:hrpct 500 with a width of 225.65 pt, aligned centre",
             in_cell(style="width:225.65pt;height:1.5pt", extra=half)),
        form(f"{cell_200}, o:hrpct 500 with no width, aligned centre", in_cell(extra=half)),
        *(form(f"{cell_200}, a width of {points} pt, aligned centre",
               in_cell(style=f"width:{points}pt;height:1.5pt")) for points in (300, 100)),
        form(f"{cell_200}, indented 36 pt left and 18 pt right, no width, aligned centre",
             lambda k: cell_table(the_rule(k, ind={"left": 720, "right": 360}) + after_rule,
                                  RULE_CELL, RULE_INDENT),
             page_break_before=True),
        form(f"{cell_200} in a text box of 300 pt, no width, aligned centre",
             lambda k: para(inline_box(k, 300, 90,
                                       cell_table(the_rule(k) + after_rule, RULE_CELL, None)
                                       + para()))),
        form("in an autofit table beside a long text, no width, aligned centre",
             lambda k: rule_table(
                 [[cell(the_rule(k) + after_rule, width(0, "auto")),
                   cell(para(run(RULE_LONG_TEXT)), width(0, "auto"))]],
                 [TEXT_W // 2] * 2)),
        form(f"{cell_200}, in a row of exactly 20 pt, no width, aligned centre",
             lambda k: rule_table(
                 [([cell(the_rule(k) + after_rule, width(RULE_CELL, "dxa"))],
                   '<w:trHeight w:val="400" w:hRule="exact"/>')],
                 [RULE_CELL], tbl_w=(RULE_CELL, "dxa"), fixed=True, ind=RULE_INDENT)),
    ]
    # The two columns come last, their label in the section before them: a label in a column
    # would wrap.
    columns_label, columns_table = form(
        "in a cell of 100 pt in the first of two columns, no width, aligned centre",
        in_cell(2000, 1440), sect=section(refs=(("headerReference", "default", "header2.xml"),)))
    return Doc(
        "E-rule-cell-width",
        "How wide Word draws a horizontal rule (VML o:hr) in a table cell of 100 and 250 pt, "
        "144 pt from the margin: without a width, with o:hrpct 500 and 250 and with widths of "
        "60 and 300 pt, aligned left, centre and right, in a nested table and in a table in "
        "the header, the same in the body; and in a cell of 200 pt with o:hrpct 500 and a "
        "width, 100 pt wide, indented, in a text box, two columns, an autofit table and an "
        "exact row",
        body
        + para(run("The page of the header's cases ends here."),
               sect=section(refs=(("headerReference", "default", "header1.xml"),)))
        + "".join(label + content for label, content in forms)
        + columns_label + columns_table + para(run("End of the document.")),
        headers=(header_part("header1.xml", header + para()),
                 header_part("header2.xml", para())),
        last_section=section(kind="continuous", cols=TWO_COLUMNS),
    )


# The room below which Word cuts a header, past E-header-cut-room (#723): in that document's
# Word reference Word cuts with 15 to 19 pt of room on every page size, and
# E-header-cut-threshold case 16 (A5) shows no cut with 19.9 pt. No footers, and the header
# lines, their height and the document grid as in E-header-cut-room.
HEADER_ROOM_2_GROUPS = [("A4", (PAGE_W, PAGE_H), 60), ("A3", A3, 89), ("A5", A5, 39)]
HEADER_ROOMS_2 = (19.2, 19.4, 19.6, 19.8, 20, 21, 24, 30)


def header_cut_room_2() -> Doc:
    cases = []
    for page, size, count in HEADER_ROOM_2_GROUPS:
        for room in HEADER_ROOMS_2:
            distance = size[1] - MARGIN - 240 * count - twips(room)
            cases.append((f"{page}, header {count} at {distance / 20:g} pt, no footer, "
                          f"{room:g} pt left",
                          exact_lines_para("header", count), "",
                          {"size": size, "header_distance": distance}))
    body, parts, last = cut_sections(cases, empty_footers=True)
    return Doc(
        "E-header-cut-room-2",
        "With how much room left to the body Word stops cutting a header: 19.2, 19.4, 19.6, "
        "19.8, 20, 21, 24 and 30 pt, set by the header's distance from the top edge, on A4, A3 "
        "and A5, headers of exact 12 pt lines and an empty footer in each section",
        body,
        headers=parts,
        last_section=last,
    )


# The room below which Word cuts a header, with and without a footer (#548). Word's references
# of E-header-cut-room and -2 cut with every room up to 30 pt, and their sections have an empty
# footer; E-header-cut-threshold, whose sections have none, shows no cut with 19.9 pt on A5. So
# each of these two documents asks one of the two. The header lies 35.4 pt from the edge where
# its lines alone give the room; the rooms from 8 to 30 pt are set by its distance. Without a
# footer Word leaves 204 pt and more uncut (E-header-cut); with one the headers go down to the
# lowest of which a cut takes a line, 30 lines on A4 and 20 on A5: of a header it cuts, Word
# keeps the lines within 0.4 of the page's height, 28 and 19.
HEADER_FOOTER_LINES = {"A4": range(30, 60, 2), "A5": range(20, 40, 2)}
HEADER_BARE_LINES = {"A4": range(44, 60, 2), "A5": range(24, 40, 2)}
HEADER_BARE_ROOMS = (8, 10, 12, 14, 16, 18, 19, 21, 24, 30)
# What of the footer sets the limit, on A4: (the header's lines, the footer's lines or 0 for an
# empty one, w:footer in twips). The headers of 52 and 38 lines, which leave 110.5 and 278.5 pt,
# also stand over an empty footer at 35.4 pt, and every footer here that lies within the bottom
# margin leaves the same room; under a taller footer a shorter header leaves 111.1 or 279.1 pt.
HEADER_FOOTERS = [
    (header, *footer) for header in (52, 38)
    for footer in ((1, 708), (2, 708), (3, 708), (0, 0), (0, 360), (0, 1080))
] + [(45, 10, 708), (35, 20, 708), (31, 10, 708)]


def header_cut_footer(footer: bool) -> Doc:
    cases = []

    def case(page: str, size: tuple[int, int], lines_: int, distance: int, said: str,
             footer_lines: int = 0, footer_distance: int = 708) -> None:
        # The body ends at the bottom margin, or above a footer taller than it.
        bottom = max(MARGIN, footer_distance + 240 * footer_lines)
        room = (size[1] - bottom - distance) / 20 - 12 * lines_
        # The label is the section's one line of body, and the A5 page is narrow.
        cases.append((f"{page}, header {lines_} at {distance / 20:g}, {said}, {room:.1f} left",
                      exact_lines_para("header", lines_),
                      exact_lines_para("footer", footer_lines) if footer_lines else "",
                      {"size": size, "header_distance": distance,
                       "footer_distance": footer_distance}))

    for page, size, count in HEADER_ROOM_2_GROUPS:
        for lines_ in (HEADER_FOOTER_LINES if footer else HEADER_BARE_LINES).get(page, ()):
            case(page, size, lines_, 708, "empty footer" if footer else "no footer")
        if not footer:
            for room in HEADER_BARE_ROOMS:
                case(page, size, count, size[1] - MARGIN - 240 * count - twips(room), "no footer")
    for lines_, footer_lines, distance in HEADER_FOOTERS if footer else ():
        case("A4", (PAGE_W, PAGE_H), lines_, 708,
             (f"footer {footer_lines}" if footer_lines else "empty footer")
             + f" at {distance / 20:g}", footer_lines, distance)
    body, parts, last = cut_sections(cases, empty_footers=footer)
    return Doc(
        f"E-header-cut-{'empty' if footer else 'without'}-footer",
        "With how much room left to the body Word stops cutting a header, "
        + ("each section with an empty footer 35.4 pt from the edge: 38.5 to 374.5 pt on A4 and "
           "31.9 to 247.9 pt on A5, set by the header's lines; and on A4 with footers of 1, 2, "
           "3, 10 and 20 lines and empty ones 0, 18 and 54 pt from the edge, at about 111 and "
           "279 pt" if footer else
           "no section with a footer: 38.5 to 206.5 pt on A4 and 31.9 to 199.9 pt on A5, set "
           "by the header's lines, and 8 to 30 pt on A4, A3 and A5, set by its distance from "
           "the top edge")
        + "; headers of exact 12 pt lines",
        body,
        headers=parts,
        last_section=last,
    )


# The space between Chinese and Latin text and the marks that hang past a line's end (#794).
# In Word's references of generated/notice-zh and generated/contract-zh Word does both; in the
# documents of the Word sweep (tools/word-sweep, family 6) it does neither. Those two have
# zh-CN as the East Asian language of the document defaults and of w:themeFontLang and an East
# Asian font in the defaults, their digits stand in the run of the Chinese text, and they
# compress punctuation (w:characterSpacingControl compressPunctuation).
#
# E-east-asian-spacing-*: which of these turns the two on, a document for each choice of the
# first three, and in it the languages of the runs and of the paragraph mark. The marks and the
# space themselves are asked by the two documents after these, whose defaults are all Chinese.
# All of them compress punctuation; the setting is asked by a twin with doNotCompress of the
# document all of whose defaults are Chinese and of the one about the marks (-nocompress).
HAN_TEXT = "本合同条款由双方共同确认后生效并各执壹份为凭证此后"
HAN_LANGS = (None, "zh-CN", "en-US")


def han_run(value: str, size: float, lang: str | None = None, hint: bool = False) -> str:
    """A run of Chinese text in SimSun, one em a character, its Latin text in Times New Roman."""
    fonts = 'w:ascii="Times New Roman" w:hAnsi="Times New Roman" w:eastAsia="SimSun"'
    if hint:
        fonts += ' w:hint="eastAsia"'
    hp = half_points(size)
    props = f'<w:rFonts {fonts}/><w:sz w:val="{hp}"/><w:szCs w:val="{hp}"/>'
    return solidus_run(value, props + (f'<w:lang w:eastAsia="{lang}"/>' if lang else ""))


def small_label(n: int, label: str) -> str:
    return para(run(f"Case {n:02d}: {label}", size=8), keep_next=True, space=spacing(before=3))


def han_line(count: float, size: float) -> dict[str, int]:
    """The right indent that leaves a line count characters of the size wide."""
    return {"right": TEXT_W - round(count * size * 20)}


def han_document(name: str, purpose: str, body: str, **options) -> Doc:
    """A document whose defaults are those of the Chinese business documents."""
    settings = {
        "character_spacing": "compressPunctuation",
        "default_east_asian_lang": "zh-CN",
        "theme_font_lang": ("en-US", "zh-CN", "ar-SA"),
        "run_default_fonts": ('w:ascii="Times New Roman" w:hAnsi="Times New Roman" '
                              'w:eastAsia="SimSun" w:cs="Times New Roman"'),
    }
    return Doc(name, purpose, body + para(run("End of the document.")), **{**settings, **options})


def compression(compress: bool) -> tuple[str, str]:
    """The end of the name and the w:characterSpacingControl of a document that compresses
    punctuation or does not."""
    return ("", "compressPunctuation") if compress else ("-nocompress", "doNotCompress")


def east_asian_spacing(defaults: str, theme: str, font: str, compress: bool = True) -> Doc:
    body, n = "", 0
    for mark in HAN_LANGS:
        for lang in HAN_LANGS:
            for together in (True, False):
                n += 1
                said = "one run" if together else "digits in runs of their own"
                body += small_label(n, f"w:lang of the mark {mark or 'none'}, of the runs "
                                       f"{lang or 'none'}, {said}")
                pieces = ["日期", "2026", "年", "3", "月", "12", "日止"]
                content = "".join(han_run(piece, 12, lang)
                                  for piece in (["".join(pieces)] if together else pieces))
                props = {"mark": f'<w:lang w:eastAsia="{mark}"/>' if mark else None}
                body += para(content, **props)
                # Half of the comma, the 21st character, has room.
                body += para(han_run(HAN_TEXT[:20] + "，" + HAN_TEXT[:6], 12, lang),
                             jc="both", ind=han_line(20.5, 12), **props)
    short = "-".join(("zh" if defaults == "zh-CN" else "en", "zh" if theme == "zh-CN" else "en",
                      font.lower()))
    suffix, control = compression(compress)
    return han_document(
        f"E-east-asian-spacing-{short}{suffix}",
        "Whether Word sets a space between Chinese characters and digits and lets a comma hang "
        f"past the line's end where the document defaults have the East Asian language "
        f"{defaults} and the font {font}, w:themeFontLang has {theme} and "
        f"w:characterSpacingControl is {control}: the paragraph mark "
        "and the runs with no language, zh-CN and en-US, the digits in the run of the "
        "Chinese text and in runs of their own",
        body,
        character_spacing=control,
        default_east_asian_lang=defaults,
        theme_font_lang=("en-US", theme, "ar-SA"),
        run_default_fonts=('w:ascii="Times New Roman" w:hAnsi="Times New Roman" '
                           f'w:eastAsia="{font}" w:cs="Times New Roman"'),
    )


# What stands between two Chinese characters: digits, letters of three scripts, and marks.
SPACE_SIGNS = ("7", "x", "Ω", "Я", "é", "%", "(", ")", "-", ".", ",", "/", "$", "+", "“", "，",
               "2026", "A4", "3%", "(7)", "-7", "7.")
SPACE_OTHERS = (("Hiragana", "あい"), ("Katakana", "アイ"), ("Hangul", "한글"), ("Bopomofo", "ㄅㄆ"),
                ("full-width digits", "１２"), ("a circled digit", "①②"))


def east_asian_latin_space() -> Doc:
    cases = [(f"[{sign}] between Chinese characters, {size} pt",
              para(han_run(f"中文{sign}中文{sign}中文", size)))
             for size in (12, 16) for sign in SPACE_SIGNS]
    off = '<w:{0} w:val="0"/>'
    for name in ("autoSpaceDE", "autoSpaceDN"):
        cases += [(f"[{sign}], w:{name} 0", para(han_run(f"中文{sign}中文{sign}中文", 12),
                                                 space=off.format(name)))
                  for sign in ("7", "x")]
    for sign in ("7", "x"):
        cases += [
            (f"[{sign}] with a space typed on both sides",
             para(han_run(f"中文 {sign} 中文 {sign} 中文", 12))),
            (f"[{sign}] of 24 pt between characters of 12 pt",
             para(han_run("中文", 12) + han_run(sign, 24) + han_run("中文", 12))),
            (f"[{sign}] of 12 pt between characters of 24 pt",
             para(han_run("中文", 24) + han_run(sign, 12) + han_run("中文", 24))),
            (f"[{sign}] first in its paragraph and last", para(han_run(f"{sign}中文{sign}", 12))),
            (f"[{sign}] after a tab and before one",
             para(han_run(f"中文{TAB}{sign}中文{sign}{TAB}中文", 12))),
        ]
        for count, where in ((10.3, "after ten characters, at the line's end"),
                             (10.1, "after ten characters, at the next line's start")):
            digits = sign * (1 if count == 10.3 else 4)
            cases.append((f"[{digits}] {where}",
                          para(han_run(HAN_TEXT[:10] + digits + HAN_TEXT[:9], 12),
                               ind=han_line(count + 0.5 * (count == 10.3), 12))))
        cases.append((f"[{sign}] after every two characters of a justified line",
                      para(han_run("".join(HAN_TEXT[2 * k:2 * k + 2] + sign for k in range(12)),
                                   12), jc="both", ind=han_line(20.4, 12))))
    for script, sample in SPACE_OTHERS:
        cases.append((f"{script} beside 7 and x", para(han_run(f"{sample}7{sample}x{sample}", 12))))
    body = "".join(small_label(n, label) + content for n, (label, content) in enumerate(cases, 1))
    return han_document(
        "E-east-asian-latin-space",
        "The space Word sets between Chinese characters and other text, on each side: digits, "
        "Latin, Greek and Cyrillic letters and marks at 12 and 16 pt, w:autoSpaceDE and "
        "w:autoSpaceDN off, a space typed, two sizes, a paragraph's ends, a tab, a line's end, "
        "a justified line, and kana, Hangul and full-width digits in place of the Chinese; "
        "w:characterSpacingControl is compressPunctuation",
        body,
    )


# A mark can stay on a line that is too short for it because it hangs past the end or, where
# Word compresses punctuation, because it is set half as wide. The page tells the two apart:
# - where the line has no room for the mark, or less than half its width, only one that hangs
#   stays;
# - in a justified line with room for half of it or more, the left edge of a mark that hangs
#   whole is at the line's end, with the 20 characters before it spread that far; that of a
#   narrower mark is half an em before the end; and where the characters are not spread at all
#   it is 20 em from the line's start. With room for half, the last two are one place, and the
#   rooms of 0.6 em and more tell them apart;
# - the first of two marks in a row is full or half as wide by the left edge of the second;
# - the twin that does not compress punctuation has the marks that hang alone.
HANGING_MARKS = "，。、；：！？）」』】》”’％%,.)]"
# The widths of the marks of Times New Roman in 1/2048 em; the others are one em wide.
HANGING_NARROW = {"%": 1706, ",": 512, ".": 512, ")": 682, "]": 682}


def east_asian_hanging(compress: bool = True) -> Doc:
    def line(tail: str, count: float, size: float = 12, jc: str = "left", **props) -> str:
        return para(han_run(HAN_TEXT[:20] + tail + HAN_TEXT[:6], size, hint=True), jc=jc,
                    ind=han_line(count, size), **props)

    cases = [(f"[{mark}] after 20 characters, room for {said} of it, {jc}",
              line(mark, 20 + share * HANGING_NARROW.get(mark, 2048) / 2048, jc=jc))
             for jc in ("left", "both") for said, share in (("half", 0.5), ("none", 0))
             for mark in HANGING_MARKS]
    cases += [(f"[，] after 20 characters, room for {room:g} em of it, {size} pt, {jc}",
               line("，", 20 + room, size, jc))
              for jc in ("left", "both") for size in (12, 16)
              for room in (-0.5, -0.1, 0.1, 0.25, 0.4, 0.6, 0.75, 0.9, 1)]
    for jc in ("left", "both"):
        cases += [
            (f"[，] with w:overflowPunct 0, {jc}",
             line("，", 20.5, jc=jc, space='<w:overflowPunct w:val="0"/>')),
            (f"[，] with w:kinsoku 0, {jc}",
             line("，", 20.5, jc=jc, space='<w:kinsoku w:val="0"/>')),
            (f"[）。] with room for half of the first, {jc}", line("）。", 20.5, jc=jc)),
            (f"[）。] with room for one and a half, {jc}", line("）。", 21.5, jc=jc)),
            (f"[。”] with room for half of the first, {jc}", line("。”", 20.5, jc=jc)),
            (f"[，] last in its paragraph, {jc}",
             para(han_run(HAN_TEXT[:20] + "，", 12), jc=jc, ind=han_line(20.5, 12))),
        ]
    body = "".join(small_label(n, label) + content for n, (label, content) in enumerate(cases, 1))
    suffix, control = compression(compress)
    return han_document(
        f"E-east-asian-hanging{suffix}",
        "Which marks Word lets hang past the end of a line of Chinese text and by how much: 20 "
        "marks with room for half of each and for none, left-aligned and justified; a comma with "
        "rooms from half an em too little to a whole one, at 12 and 16 pt; w:overflowPunct and "
        "w:kinsoku off; two marks in a row; and a mark that ends its paragraph; "
        f"w:characterSpacingControl is {control}",
        body,
        character_spacing=control,
    )


# Chinese counting (#794): the sources disagree about 0 and about 10 to 19 inside larger numbers
# (ECMA-376 Part 1, §17.18.59 against [MS-DOCX] 2.4), and Word's references show 1 to 8 only.
CHINESE_FORMATS = ("chineseCounting", "chineseCountingThousand", "chineseLegalSimplified")
# The first number and the count of each run of list labels.
CHINESE_COUNTS = ((0, 1), (9, 4), (19, 3), (30, 1), (99, 3), (105, 1), (110, 2), (119, 2),
                  (1000, 2), (1010, 1), (1100, 2), (1110, 1), (9999, 2), (10005, 1), (10010, 1),
                  (10100, 1), (11005, 1), (11111, 1), (20000, 1), (99999, 2), (100005, 1),
                  (120000, 1), (999999, 2))
CHINESE_LARGE_COUNTS = ((217483647, 2), (2147483647, 1))
CHINESE_PAGES = (0, 10, 11, 20, 105, 110, 1010, 10000)
# Page numbers alone: a footnote's w:numStart is at most 65535 for Word, a page's w:start any
# number of 32 bits ([MS-OI29500], Part 1 §17.11.20 and §17.6.12).
CHINESE_LARGE_PAGES = (100000, 1000000)


def chinese_lists(formats: tuple[str, ...], counts: tuple[tuple[int, int], ...]) -> tuple[str, str]:
    """The body and the numbering of lists in these formats, one for each run of numbers."""
    body, definitions, numbers, n = "", "", "", 0
    for k, fmt in enumerate(formats):
        definitions += abstract_num(k, f"{0x14B00000 + k:08X}", [
            level(0, fmt, "[%1]", left=0, hanging=0, suffix="space")])
        body += para(run(f"Lists in {fmt}"), keep_next=True, space=spacing(before=6))
        for start, count in counts:
            n += 1
            numbers += num(n, k, start_override=start)
            body += "".join(para(run(f"{fmt} {start + i}", size=9), list_item=(n, 0))
                            for i in range(count))
    return body, definitions + numbers


def number_formats_chinese() -> Doc:
    body, numbering = chinese_lists(CHINESE_FORMATS, CHINESE_COUNTS)
    pages, notes = [], []
    for fmt in CHINESE_FORMATS:
        for value in CHINESE_PAGES:
            notes.append(note(run(" A footnote.")))
            contents = [run(f"Page number and footnote {value} in {fmt}: [") + page_field()
                        + run("], reference") + note_reference(len(notes))]
            pages.append(([contents], section(
                page_start=value, page_format=fmt,
                notes=section_notes(note_props(fmt=fmt, start=value, restart="eachSect")))))
        for value in CHINESE_LARGE_PAGES:
            pages.append(([[run(f"Page number {value} in {fmt}: [") + page_field() + run("]")]],
                          section(page_start=value, page_format=fmt)))
    return han_document(
        "E-number-formats-chinese",
        "Numbers in chineseCounting, chineseCountingThousand and chineseLegalSimplified: list "
        "labels from 0 to 1000000, page numbers and footnote references of 0, 10, 11, 20, 105, "
        "110, 1010 and 10000, and page numbers of 100000 and 1000000",
        body + note_pages([([[run("End of the lists")]], section())] + pages),
        numbering=numbering,
        footnotes=tuple(notes),
        last_section=pages[-1][1],
    )


def number_formats_chinese_large() -> Doc:
    body, numbering = chinese_lists(CHINESE_FORMATS, CHINESE_LARGE_COUNTS)
    return han_document(
        "E-number-formats-chinese-large",
        "List labels of 217483647, 217483648 and 2147483647 in chineseCounting, "
        "chineseCountingThousand and chineseLegalSimplified",
        body,
        numbering=numbering,
    )


# How far a justified line narrows its spaces to hold the first part of a word with a soft
# hyphen (#914). The Word sweep shows it held less far than one with a hyphen, and two
# readings fit: the line ends at a soft hyphen only when its spaces would else widen by more
# than half, or only when the room left would else be at least the hyphenation zone of 18 pt.
# With 5 words before the part a line without it is wide open, with 25 words it is not; the
# room it leaves is 14.7 pt for "fil-" and 24.4 pt for "min-". The widths are those of
# Liberation Sans at 11 pt, in units of 1/2048 em: "on " 2847, "fil-" 2161, "min-" 3982.
SOFT_PARTS = {"fil-tration": 2161, "min-ing": 3982}
SOFT_PAST = (-0.4, 0.2, 0.6, 1, 1.4, 1.8, 2.2, 2.6, 3, 3.6)
# Word holds a part with a hyphen, by #914's rule for a word, with 5 spaces up to a quarter of
# them, 3.82 pt past the end (#958), and with 25 up to 5.02 pt for "fil-" and up to 8.37 pt for
# "min-"; and from 6.44 pt on the room that a line without "min-" leaves is less than the
# hyphenation zone, or from 3.39 pt on if the space before the word does not count.
SOFT_FAR = {5: {"fil-tration": (4, 4.4), "min-ing": (4, 4.4)},
            25: {"fil-tration": (4.4, 4.8, 5.2, 5.6), "min-ing": (5, 6.2, 6.7, 8.2, 8.6)}}


def justify_soft_hyphen() -> Doc:
    props = font_props(JUSTIFY_FONT, 11)
    body, n = "", 0
    for soft in (True, False):
        for count in (5, 25):
            for word, part in SOFT_PARTS.items():
                for past in (*(SOFT_PAST if soft else SOFT_PAST[1::4]), *SOFT_FAR[count][word]):
                    n += 1
                    line = round((count * 2847 + part) * 11 * 20 / 2048 - past * 20)
                    said = "a soft hyphen" if soft else "a hyphen"
                    body += para(run(f"Case {n:02d}: {count} spaces, {said} in {word}, its first "
                                     f"part ends {past:g} pt past the line's end", size=8),
                                 keep_next=True, space=spacing(before=3))
                    body += para(styled_run("on " * count, props)
                                 + (soft_hyphenated(word, props) if soft
                                    else styled_run(word, props))
                                 + styled_run(" on" * 8, props),
                                 jc="both", ind={"right": TEXT_W - line})
    return Doc(
        "E-justify-soft-hyphen",
        "Justified lines of Liberation Sans 11 pt that end at a word with a soft hyphen whose "
        "first part ends 0.4 pt before to 4.4 pt past the line's end, with 25 spaces up to 8.6 "
        "pt: with 5 and 25 spaces and a part that leaves more and less room than the "
        "hyphenation zone, and a few with a hyphen in its place: how far Word narrows the "
        "spaces to keep the part",
        body + para(run("End of the document.")),
    )


# Line breaks inside Korean words (#806). In Word's reference of E-solidus-break case 20,
# Word moves a whole Hangul word to the next line. There a syllable of Malgun Gothic at 11 pt
# is 11.03 pt wide ("한국/조선" 48.36 pt with a solidus of Calibri); no reference measures
# Batang's. Each line ends about halfway into the syllable after the last one it holds. The
# Latin text is in Calibri (the w:ascii font), measured by Carlito's advances.
HANGUL_WORD = "도서관이용"
HANGUL_CASES = [
    # (what the label says, font, language, the w:wordWrap value or None, the text after
    # "Case NN ", the line's width in twips)
    ("a word", "Malgun Gothic", "ko-KR", None, HANGUL_WORD, 1512),
    ("a word", "Malgun Gothic", "ko-KR", "0", HANGUL_WORD, 1512),
    ("a word", "Malgun Gothic", "ko-KR", "1", HANGUL_WORD, 1512),
    ("a long word", "Malgun Gothic", "ko-KR", None, "도서관이용안내문" * 2, 1910),
    ("a long word", "Malgun Gothic", "ko-KR", "0", "도서관이용안내문" * 2, 1910),
    ("after a Latin word", "Malgun Gothic", "ko-KR", None, "library " + HANGUL_WORD,
     2138),
    ("joined to Latin", "Malgun Gothic", "ko-KR", None, "library" + HANGUL_WORD,
     2088),
    ("after a solidus", "Malgun Gothic", "ko-KR", None, "이용안내/" + HANGUL_WORD, 2260),
    ("before a parenthesis", "Malgun Gothic", "ko-KR", None, HANGUL_WORD + "(별관)",
     2020),
    ("Hangul, then Han", "Malgun Gothic", "ko-KR", None, "도서관圖書館", 1512),
    ("Han, then Hangul", "Malgun Gothic", "ko-KR", None, "圖書館도서관", 1512),
    ("a word", "Malgun Gothic", "zh-CN", None, HANGUL_WORD, 1512),
    ("a word", "Malgun Gothic", None, None, HANGUL_WORD, 1512),
    ("a word", "Batang", "ko-KR", None, HANGUL_WORD, 1512),
    ("a word", "Batang", "ko-KR", "0", HANGUL_WORD, 1512),
]


def hangul_break() -> Doc:
    body = ""
    for n, (what, font, lang, wrap, value, size) in enumerate(HANGUL_CASES, 1):
        props = f'<w:rFonts w:eastAsia="{font}"/>'
        if lang:
            props += f'<w:lang w:eastAsia="{lang}"/>'
        said = "not written" if wrap is None else wrap
        label = (f"Case {n:02d}: {what}, {font}, {lang or 'no w:lang'}, w:wordWrap {said}, "
                 f"a line of {size / 20:g} pt")
        space = "" if wrap is None else f'<w:wordWrap w:val="{wrap}"/>'
        body += (para(solidus_run(label, props), keep_next=True, space=spacing(before=6))
                 + para(solidus_run(f"Case {n:02d} {value}", props), space=space or None,
                        ind={"right": TEXT_W - size}))
    return Doc(
        "E-hangul-break",
        "Where Word ends a line inside or before a word of Hangul syllables: w:wordWrap not "
        "written, 0 and 1, a word longer than the line, after and joined to a Latin word, "
        "after a solidus, before a parenthesis, beside Chinese characters, with the language "
        "zh-CN and none, in Malgun Gothic and in Batang",
        body + para(run("End of the document.")),
    )


# Whether Word measures a lowered line at the foot of a page by its baseline or by the bottom of
# its glyphs (#677). Noto Sans 10 pt, in the TrueType build installed for Word's renders, has
# a descent of 293 of its 1000 units (OS/2 sTypoDescender), 2.93 pt. A line of exactly 20 pt
# has its baseline 16 pt down (E-line-exact). Each case is a section of its own with a
# paragraph of 36 such lines, all lowered by w:position, under a top margin that leaves the
# 36th line's box ending 1 pt above the body's bottom: its baseline, not lowered, is 5 pt
# above that bottom. Distances of the 36th line's lowered baseline and glyphs' bottom from
# the edge the case is about, in points, negative above it:
#   body's bottom, bottom margin 36 pt: lowered 1 pt, -4 and -1.07; 3.5 pt, -1.5 and +1.43;
#     6.5 pt, +1.5 and +4.43 (all more than 29 pt above the page's edge);
#   page's edge, bottom margin 10 pt: lowered 11 pt, -4 and -1.07; 13.5 pt, -1.5 and +1.43;
#     16.5 pt, +1.5 and +4.43 (all past the body's bottom, by 6 to 11.5 pt at the baseline).
MEASURE_FONT, MEASURE_LINES, MEASURE_LINE = "Noto Sans", 36, 20
MEASURE_CASES = [
    # (the bottom margin in pt, the lowering in pt)
    (36, 1), (36, 3.5), (36, 6.5), (10, 11), (10, 13.5), (10, 16.5),
]


def lowered_foot_measure() -> Doc:
    f = attr(MEASURE_FONT)
    body, last = "", ""
    for n, (margin, lowering) in enumerate(MEASURE_CASES, 1):
        props = (f'<w:rFonts w:ascii="{f}" w:hAnsi="{f}" w:eastAsia="{f}" w:cs="{f}"/>'
                 f'<w:position w:val="{-half_points(lowering)}"/>'
                 '<w:sz w:val="20"/><w:szCs w:val="20"/>')
        values = [f"Case {n:02d} line 01: lowered {lowering:g} pt, bottom margin {margin} pt"]
        values += [f"Case {n:02d} line {k:02d}" for k in range(2, MEASURE_LINES + 1)]
        inner = "<w:br/>".join(text(value) for value in values)
        bottom = twips(margin)
        top = PAGE_H - bottom - twips(MEASURE_LINES * MEASURE_LINE + 1)
        last = section(margins=(top, bottom))
        body += para(f"<w:r><w:rPr>{props}</w:rPr>{inner}</w:r>", widow_control=False,
                     space=spacing(before=0, after=0, line=("exact", MEASURE_LINE)),
                     mark=props, sect=None if n == len(MEASURE_CASES) else last)
    return Doc(
        "E-lowered-foot-measure",
        "Whether Word measures a line lowered by w:position at the foot of a page by its "
        "baseline or by the bottom of its glyphs: Noto Sans 10 pt in lines of exactly 20 pt, "
        "the last line's baseline and glyphs both above, on either side of and both past the "
        "body's bottom (bottom margin 36 pt) and the page's edge (bottom margin 10 pt); one "
        "section per case, 36 lines broken by w:br, widow control off",
        body,
        last_section=last,
    )


# Endnotes cut across pages and beside footnotes (#837), and rows of merged cells (#835).
# Body and note paragraphs have lines of exactly 12 pt (58 to a page, 1.9 pt to spare), the
# note text 10 pt; only the separators are lines of single spacing. The geometry rests on a
# separator of one line of Liberation Sans 11 pt, about 12.65 pt.
LIBERATION_FONTS = " ".join(f'w:{slot}="Liberation Sans"'
                            for slot in ("ascii", "hAnsi", "eastAsia", "cs"))
ENDNOTE_LINES = 12


def end_note(content: str, widow: bool = True, **props) -> str:
    """An endnote of one paragraph of exact 12 pt lines."""
    return note(content, kind="endnote", space=props.pop("space", EXACT_12),
                widow_control=None if widow else False, **props)


def end_ref(n: int) -> str:
    return note_reference(n, "endnote")


def end_body(label: str, count: int, note_id: int) -> str:
    """count one-line paragraphs: the label, then Line 02 ..., line 02 holding the reference
    of endnote note_id."""
    return page_para(run(label)) + numbered_with_refs("Line", count, {2: end_ref(note_id)}, 2)


# (lines of body text on the page, widow control of the note). The body holds 697.9 pt. After
# 53 lines 61.9 pt are left: the separator and four lines of the note. After 56 lines: the
# separator and one line. After 46: the separator and eleven of the twelve lines. After 57:
# 13.9 pt, the separator and no line.
END_CUT_CASES = [(53, True), (53, False), (56, True), (56, False), (46, True), (46, False),
                 (57, True)]
END_LONG_NOTE = 120
END_LONG_BODY = 10


def end_label(count: int, lines_: int, widow: bool) -> str:
    return (f"{count} lines of text, then an endnote of {lines_} lines, widow control "
            f"{'on' if widow else 'off'}")


def endnote_pages(mode: int = 15) -> Doc:
    # Every case is a section of its own that starts on a new page, with w:pos sectEnd in the
    # settings and in each section (E-endnote-section-end and -section ask which of the two
    # places counts), so that each asks what happens at the end of a section. What the
    # document's end does is asked by E-endnote-pages-end, -end-off, -notice and -room-end.
    # The last section holds no note, so that no case stands at the document's end.
    cases = [(count, ENDNOTE_LINES, widow) for count, widow in END_CUT_CASES]
    cases.insert(6, (END_LONG_BODY, END_LONG_NOTE, True))
    props = section_notes(endnotes=note_props(pos="sectEnd"))
    body, notes = "", []
    for n, (count, lines_, widow) in enumerate(cases, 1):
        text_ = end_body(f"Case {n:02d}: {end_label(count, lines_, widow)}", count - 1, n)
        last = page_para(run(f"Line {count:02d}"), sect=section(notes=props))
        body += text_ + last
        notes.append(end_note(note_lines(f"Note {n}", lines_), widow))
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-endnote-pages{suffix}",
        "Endnotes at the end of a section (w:pos sectEnd) cut across pages: which lines of a "
        "note of 12 lines stay below 53, 56 and 46 lines of text, with and without widow "
        "control; a note of 120 lines; and below 57 lines, room for the separator alone: the "
        f"separators, and where they stand; Liberation Sans; in compatibility mode {mode}",
        body + page_para(run("End of the document.")),
        mode=mode,
        endnotes=tuple(notes),
        endnote_props=note_props(pos="sectEnd"),
        run_default_fonts=LIBERATION_FONTS,
        last_section=section(notes=props),
    )


def endnote_pages_end(name: str, count: int, widow: bool, notice: bool = False) -> Doc:
    # The document's end can be asked once in a document, so each case has its own.
    label = f"Case 01: {end_label(count, ENDNOTE_LINES, widow)}"
    if notice:
        label += ", with a notice"
    purpose = (f"An endnote of {ENDNOTE_LINES} lines after {count} lines of text at the end of "
               f"the document, widow control {'on' if widow else 'off'}")
    purpose += (", with a continuation notice: where the note is cut and where the notice "
                "stands" if notice else ": which lines stay and which separators stand")
    return Doc(
        name,
        purpose + "; Liberation Sans; in compatibility mode 15",
        end_body(label, count, 1),
        endnotes=(end_note(note_lines("Note 1", ENDNOTE_LINES), widow),),
        endnote_continuation_notice=(
            para(run("Continuation notice: the endnote goes on overleaf."),
                 p_style="EndnoteText", space=EXACT_12) if notice else ""),
        run_default_fonts=LIBERATION_FONTS,
    )


END_WIDE = ("this endnote runs on with more words so that it wraps in a column of the text and "
            "once more in the full width of the page, which shows how wide Word sets it")
# A picture of 72 x 36 pt in an endnote.
END_PICTURE = ("image1.png", grey_png(8, 4))


def endnote_beside(mode: int = 15) -> Doc:
    # Endnotes of each section end (w:pos sectEnd), each case on a new page: none of these
    # asks about the document's end. The last case repeats the first on the document's last
    # page, where the end of the section is the end of the document.
    props = section_notes(endnotes=note_props(pos="sectEnd"))
    end = section(notes=props)
    body, notes, footnotes = "", [], []

    def both(n: int) -> str:
        footnotes.append(note(run(f" Footnote {len(footnotes) + 1}, one line."),
                              space=EXACT_12))
        notes.append(end_note(run(f" Endnote {len(notes) + 1}, one line.")))
        return (page_para(run(f"Case {n:02d}: a footnote and an endnote on one page"))
                + page_para(run("Line 02 holds a footnote reference")
                            + note_reference(len(footnotes)))
                + page_para(run("Line 03 holds an endnote reference") + end_ref(len(notes))))

    def closing(content: str, **space) -> str:
        return page_para(content, sect=end, **space)

    body += both(1) + closing(run("Line 04"))
    # Case 02: 43 lines and 6 pt, a footnote of 5 lines and an endnote of 10 lines. Below the
    # text 175.9 pt are left; the footnote and its separator take 72.65 pt, which leaves the
    # endnote's separator and 7 lines.
    footnotes.append(note(note_lines("Footnote 2", 5), space=EXACT_12))
    notes.append(end_note(note_lines("Endnote 2", 10)))
    body += (page_para(run("Case 02: 43 lines and 6 pt, a footnote of 5 lines, an endnote of 10"))
             + numbered_with_refs("Line", 42, {2: note_reference(2), 3: end_ref(2)}, 2)
             + spacer(6) + closing(run("Line 43")))
    spaces = [(None, None), (18, None), (None, 12), (18, 12)]
    for n, (after, before) in enumerate(spaces, 3):
        what = (f"{after} pt after the last text" if after else "no space after the text")
        what += (f", {before} pt before the note" if before else ", none before the note")
        number = len(notes) + 1
        gap = {"space": spacing(before=before, line=("exact", 12))} if before else {}
        notes.append(end_note(run(f" Endnote {number}, one line."), **gap))
        last = {"space": spacing(after=after, line=("exact", 12))} if after else {}
        body += (page_para(run(f"Case {n:02d}: {what}"))
                 + closing(run("Line 02, the last of the text") + end_ref(number), **last))
    # Case 07: a table and a paragraph after it in an endnote.
    number = len(notes) + 1
    cells = [[cell(page_para(run(f"Cell {r}{c}"), p_style="EndnoteText")) for c in "ab"]
             for r in (1, 2)]
    notes.append(end_note(run(f" Endnote {number}, before its table."))
                 + rule_table(cells, HALF_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True)
                 + page_para(run(f"Endnote {number}, after its table."), p_style="EndnoteText"))
    body += (page_para(run("Case 07: a table of 2 x 2 in an endnote"))
             + closing(run("Line 02 holds the reference") + end_ref(number)))
    # Case 08: an inline picture in a line of an endnote, in single spacing so that the
    # picture makes its line tall.
    number = len(notes) + 1
    picture = picture_run(inline_drawing(1, 72, 36, drawing_picture(END_PICTURE[0], 72, 36)))
    notes.append(note(run(f" Endnote {number}, a picture: ") + picture,
                      run(f"Endnote {number}, the line after it."), kind="endnote"))
    body += (page_para(run("Case 08: an inline picture of 72 x 36 pt in an endnote"))
             + closing(run("Line 02 holds the reference") + end_ref(number)))
    body += both(9)
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-endnote-beside{suffix}",
        "Endnotes at the end of each section beside other content: a footnote on the same "
        "page, where both fit and where they do not; 18 pt after the last text and 12 pt "
        "before the first note, each and both; a table and an inline picture in an endnote; "
        f"Liberation Sans; in compatibility mode {mode}",
        body,
        mode=mode,
        media=(END_PICTURE,),
        footnotes=tuple(footnotes),
        endnotes=tuple(notes),
        endnote_props=note_props(pos="sectEnd"),
        run_default_fonts=LIBERATION_FONTS,
        last_section=end,
    )


ENDNOTE_COLUMNS = '<w:cols w:num="2" w:space="708"/>'
NARROW_SIDES = (2880, 2880)


def endnote_section_columns() -> Doc:
    # w:pos sectEnd for endnotes in sections of two columns and before a continuous section
    # with other margins (#837 case 6). A long note shows the width Word gives it. Each pair
    # of cases starts on a new page. The labels are short enough for a column of 208 pt.
    props = section_notes(endnotes=note_props(pos="sectEnd"))
    notes: list[str] = []
    body = ""

    def add(label: str, count: int, sect: str) -> None:
        nonlocal body
        number = len(notes) + 1
        notes.append(end_note(run(f" Endnote {number}: {END_WIDE}.")))
        contents = [run(label), run("Line 02 holds a reference") + end_ref(number)]
        contents += [run(f"Line {k:02d}") for k in range(3, count + 1)]
        body += "".join(page_para(c, sect=sect if k == len(contents) else None)
                        for k, c in enumerate(contents, 1))

    add("Case 01: two columns, 6 lines", 6, section(notes=props, cols=ENDNOTE_COLUMNS))
    add("Case 02: two columns, 64 lines", 64, section(notes=props, cols=ENDNOTE_COLUMNS))
    add("Case 03: two columns, 11 lines", 11, section(notes=props, cols=ENDNOTE_COLUMNS))
    body += (page_para(run("After case 03: a continuous section of one column"))
             + page_para(run("Its margins are 144 pt, its last line."),
                         sect=section(kind="continuous", notes=props, sides=NARROW_SIDES)))
    add("Case 04: one column, 6 lines", 6, section(notes=props))
    body += page_para(run("After case 04: a continuous section, margins of 144 pt"))
    body += page_para(run("End of the document."))
    return Doc(
        "E-endnote-section-columns",
        "Where w:pos sectEnd puts a section's endnotes, and how wide: in sections of two "
        "columns that hold short text, text into the second column, and text that a "
        "continuous section follows; and in a section of one column followed by a continuous "
        "section with margins of 144 pt; Liberation Sans; in compatibility mode 15",
        body,
        endnotes=tuple(notes),
        endnote_props=note_props(pos="sectEnd"),
        run_default_fonts=LIBERATION_FONTS,
        last_section=section(kind="continuous", notes=props, sides=NARROW_SIDES),
    )


def v_para(value: str = "", count: int = 1, line: float = 12, after: float | None = None,
           mark: str | None = None) -> str:
    """A cell's paragraph of count lines of exactly line pt, "value, line k", or an empty one,
    with after pt after it; mark is the content of its mark's w:rPr."""
    content = lines([f"{value}, line {k}" for k in range(1, count + 1)]) if value else ""
    return para(content, space=spacing(after=after, line=("exact", line)), mark=mark)


def v_margin(side: str, points: float) -> str:
    return f'<w:tcMar><w:{side} w:w="{twips(points)}" w:type="dxa"/></w:tcMar>'


def v_box() -> str:
    """A cell's 4 pt box."""
    return "<w:tcBorders>" + "".join(
        f'<w:{side} w:val="single" w:sz="32" w:space="0" w:color="000000"/>'
        for side in ("top", "left", "bottom", "right")) + "</w:tcBorders>"


def v_table(rows: list, columns: int = 3, borders: bool = True) -> str:
    """A fixed table over the text width, in columns of equal width; without borders, the
    table's own borders are none."""
    xml = rule_table(rows, [TEXT_W // columns] * columns, tbl_w=(TEXT_W // columns * columns,
                                                                 "dxa"), fixed=True)
    if not borders:
        xml = re.sub(r'<w:tblBorders>.*?</w:tblBorders>',
                     "<w:tblBorders>" + "".join(
                         f'<w:{s} w:val="nil"/>'
                         for s in ("top", "left", "bottom", "right", "insideH", "insideV"))
                     + "</w:tblBorders>", xml)
    return xml


def v_own(value: str) -> tuple[str, str]:
    return cell(v_para(value))


def v_start(content: str, tc_pr: str = "") -> tuple[str, str]:
    return cell(content, RESTART + tc_pr)


def v_on(content: str | None = None, tc_pr: str = "") -> tuple[str, str]:
    return cell(v_para() if content is None else content, GO_ON + tc_pr)


def v_space_after(n: int, merged: int) -> str:
    """Row 2 holds only merged cells: the rest of A from row 1, B starting with merged lines
    and 8 pt after, and C starting with one line."""
    return v_table([
        [v_start(v_para(f"C{n:02d} merge A")), v_own("Row 1 b"), v_own("Row 1 c")],
        [v_on(), v_start(v_para(f"C{n:02d} merge B", merged, after=8)),
         v_start(v_para("Merge C"))],
        [v_own("Row 3 own"), v_on(), v_on()],
    ])


def v_continuation_after(n: int) -> str:
    """Row 2 holds only continuations, whose empty paragraphs have 8 pt after."""
    return v_table([
        [v_start(v_para(f"C{n:02d} merge A")), v_start(v_para("Merge B")),
         v_start(v_para("Merge C"))],
        [v_on(v_para(after=8)), v_on(v_para(after=8)), v_on(v_para(after=8))],
        [v_own("Row 3 a"), v_own("Row 3 b"), v_own("Row 3 c")],
    ])


def v_borders(n: int, boxed: tuple[bool, ...]) -> str:
    """Column 1 is one merge over four rows whose cells have a box where boxed says so; column
    2 has a cell of one line in each row."""
    rows = []
    for k, box in enumerate(boxed):
        tc_pr = v_box() if box else ""
        first = (v_start(v_para(f"C{n:02d} merge"), tc_pr) if k == 0 else v_on(None, tc_pr))
        rows.append([first, v_own(f"Row {k + 1} b")])
    return v_table(rows, columns=2, borders=False)


def v_whose(n: int, merge_line: int, empty_line: int) -> str:
    """Row 2 holds only continuations."""
    return v_table([
        [v_start(v_para(f"C{n:02d} merge A", line=merge_line)),
         v_start(v_para("Merge B", line=merge_line)),
         v_start(v_para("Merge C", line=merge_line))],
        [v_on(v_para(line=empty_line)), v_on(v_para(line=empty_line)),
         v_on(v_para(line=empty_line))],
        [v_own("Row 3 a"), v_own("Row 3 b"), v_own("Row 3 c")],
    ])


def v_whose_start(n: int, merge_line: int, start_line: int, empty_line: int) -> str:
    """Row 2 holds continuations of A and C and the start of B."""
    return v_table([
        [v_start(v_para(f"C{n:02d} merge A", line=merge_line)), v_own("Row 1 b"),
         v_start(v_para("Merge C", line=merge_line))],
        [v_on(v_para(line=empty_line)), v_start(v_para("Merge B", line=start_line)),
         v_on(v_para(line=empty_line))],
        [v_own("Row 3 a"), v_on(), v_own("Row 3 c")],
    ])


def v_top_margin(n: int, margin: bool) -> str:
    return v_table([
        [v_start(v_para(f"C{n:02d} merge A")), v_own("Row 1 b")],
        [v_on(None, v_margin("top", 10) if margin else ""), v_own("Row 2 b")],
    ], columns=2)


def v_exact_merge(n: int, on: str) -> str:
    """A merge of six lines over two rows of exactly 22 pt; its bottom margin of 10 pt on the
    cell on names: "start", "continuation" or neither."""
    exact = '<w:trHeight w:val="440" w:hRule="exact"/>'
    margin = v_margin("bottom", 10)
    return v_table([
        ([v_start(v_para(f"C{n:02d} merge", 6), margin if on == "start" else ""),
          v_own("Row 1 b")], exact),
        ([v_on(None, margin if on == "continuation" else ""), v_own("Row 2 b")], exact),
    ], columns=2)


def v_exact_row(n: int, margins: tuple[int, int]) -> str:
    """A row of exactly 30 pt whose two cells hold five lines and have these bottom margins."""
    exact = '<w:trHeight w:val="600" w:hRule="exact"/>'
    cells = [cell(v_para(f"C{n:02d} {name}", 5), v_margin("bottom", m) if m else "")
             for name, m in zip(("left", "right"), margins)]
    return v_table([(cells, exact)], columns=2)


def v_exact_last(n: int) -> str:
    """A merge of eight lines over three rows, the last of them of exactly 24 pt."""
    exact = '<w:trHeight w:val="480" w:hRule="exact"/>'
    return v_table([
        [v_start(v_para(f"C{n:02d} merge", 8)), v_own("Row 1 b")],
        [v_on(), v_own("Row 2 b")],
        ([v_on(), v_own("Row 3 b")], exact),
    ], columns=2)


def v_hidden_mark(n: int, text: bool, hidden: bool) -> str:
    """One row: a cell with a 10 pt top margin, empty or with a line, whose only paragraph's
    mark, its end-of-cell mark, is hidden where hidden says so, beside a cell of one line."""
    content = v_para(f"C{n:02d} a" if text else "", mark=VANISH if hidden else None)
    return v_table([[cell(content, v_margin("top", 10)), v_own("Row b")]], columns=2)


def v_borders_start(n: int) -> str:
    """As v_borders with every box, and beside it a merge that starts in row 3 of column 2;
    column 3 has a cell of one line in each row."""
    rows = []
    for k in range(4):
        first = (v_start(v_para(f"C{n:02d} merge A"), v_box()) if k == 0
                 else v_on(None, v_box()))
        second = (v_start(v_para("Merge B")) if k == 2
                  else v_on() if k == 3 else v_own(f"Row {k + 1} b"))
        rows.append([first, second, v_own(f"Row {k + 1} c")])
    return v_table(rows, borders=False)


def v_cut_margins(n: int) -> str:
    """One row of two boxed cells of 66 lines each, the right one with a 10 pt top margin: at
    the top of a page it holds more than the page does."""
    return v_table([[cell(v_para(f"C{n:02d} left", 66), v_box()),
                     cell(v_para(f"C{n:02d} right", 66), v_box() + v_margin("top", 10))]],
                   columns=2)


def table_vmerge_rows() -> Doc:
    cases = [
        ("row 2 has merged cells only; B starts there, 1 line, 8 pt after",
         lambda n: v_space_after(n, 1)),
        ("row 2 has merged cells only; B starts there, 2 lines, 8 pt after",
         lambda n: v_space_after(n, 2)),
        ("row 2 has only continuations, their empty paragraphs 8 pt after",
         v_continuation_after),
        ("a merge over 4 rows, each of its cells with a 4 pt box",
         lambda n: v_borders(n, (True,) * 4)),
        ("as case 04, no boxes", lambda n: v_borders(n, (False,) * 4)),
        ("as case 04, a box on the merge's first cell only",
         lambda n: v_borders(n, (True, False, False, False))),
        ("row 2 continuations, empty paragraphs 20 pt; merges' lines 12 pt",
         lambda n: v_whose(n, 12, 20)),
        ("row 2 continuations, empty paragraphs 12 pt; merges' lines 20 pt",
         lambda n: v_whose(n, 20, 12)),
        ("row 2 starts B, 12 pt line; continuations 20 pt; A and C 12 pt",
         lambda n: v_whose_start(n, 12, 12, 20)),
        ("row 2 starts B, 12 pt line; continuations 12 pt; A and C 20 pt",
         lambda n: v_whose_start(n, 20, 12, 12)),
        ("a continuation with a 10 pt top margin beside a cell without one",
         lambda n: v_top_margin(n, True)),
        ("as case 11, no margin", lambda n: v_top_margin(n, False)),
        ("6 lines merged over 2 rows of exactly 22 pt; 10 pt bottom margin, first cell",
         lambda n: v_exact_merge(n, "start")),
        ("as case 13, the margin on the continuation cell only",
         lambda n: v_exact_merge(n, "continuation")),
        ("as case 13, no margin", lambda n: v_exact_merge(n, "")),
        ("a row of exactly 30 pt; bottom margins 0 left, 10 pt right",
         lambda n: v_exact_row(n, (0, 10))),
        ("as case 16, bottom margins 10 pt left, 0 right", lambda n: v_exact_row(n, (10, 0))),
        ("as case 16, no bottom margins", lambda n: v_exact_row(n, (0, 0))),
        ("8 lines merged over 3 rows, the last of exactly 24 pt", v_exact_last),
        ("empty cell, 10 pt top margin, hidden end-of-cell mark; b beside",
         lambda n: v_hidden_mark(n, False, True)),
        ("one line, 10 pt top margin, hidden end-of-cell mark; b beside",
         lambda n: v_hidden_mark(n, True, True)),
        ("as case 20, the end-of-cell mark not hidden",
         lambda n: v_hidden_mark(n, False, False)),
        ("as case 04, and a merge starting in row 3 of column 2", v_borders_start),
        ("a row cut over pages, 66 lines a cell; top margins 0 left, 10 pt right",
         v_cut_margins),
    ]
    body = ""
    for n, (label, make) in enumerate(cases, 1):
        body += (para(run(f"Case {n:02d}: {label}"), page_break_before=n in (7, 13, 19, 24),
                      space=spacing(before=24, line=("exact", 12)))
                 + make(n) + page_para(run(f"Case {n:02d}: the line under the table")))
    return Doc(
        "E-table-vmerge-rows",
        "Rows tied by vertically merged cells (w:vMerge): space after in a row of merged "
        "cells; borders of the cells inside a merge; whose line sets the height of a row of "
        "continuations; a continuation's top margin; where a merge over rows of exact height "
        "and cells of a row of exact height are cut by bottom margins; a merge whose last row "
        "is exact; a hidden end-of-cell mark; borders beside a starting merge; top margins "
        "where a row is cut over pages; 10 pt Liberation Sans; in compatibility mode 15",
        body,
        run_default_fonts=LIBERATION_FONTS,
        run_default_size=10,
    )


# Pictures turned and mirrored in DrawingML (#785, for #788): rot, flipH and flipV of the
# picture's a:xfrm, rot in units of 1/60000 degree. A frame placed 40 pt below its paragraph
# takes 40 to 112 pt down; turned about its centre, or with its box in the frame's place, it
# reaches no higher than 4 pt and no lower than 184 pt, so it stays below the case's label, and
# whether it takes the lines of 12.65 pt above its frame shows which of those readings Word
# follows. Only if the effect extent of cases 15 and 16 is added to the turned box, as
# LibreOffice does, does that box start 32 pt above its paragraph, 36 pt above the picture in
# it, and move the label, which tells that reading.
TURNED_DOWN = 40
TURNED_ACROSS = 72
# The effect extent Word writes for a turn by 90 degrees of a picture of 144 x 72 pt.
TURNED_EFFECTS = (0, 36, 0, 36)


def picture_turned(mode: int = 15) -> Doc:
    width, height = PATTERN_SIZE

    def graphic_of(turn: str, crop: bool) -> str:
        return drawing_picture("image1.png", width, height, turn=turn,
                               crop='<a:srcRect l="10000"/>' if crop else "")

    def floating(n: int, turn: str = "", crop: bool = False, wrap: str = TOP_AND_BOTTOM,
                 effects: tuple[float, float, float, float] = (0, 0, 0, 0)) -> str:
        return picture_run(anchored_drawing(
            n, width, height, graphic_of(turn, crop), across=("margin", TURNED_ACROSS),
            down=("paragraph", TURNED_DOWN), wrap=wrap, effects=effects))

    def label(number: str, what: str, new_page: bool) -> str:
        return para(run(f"Case {number}: {what}"), keep_next=True,
                    page_break_before=new_page)

    def block(number: str, what: str, drawing: str, new_page: bool = False) -> str:
        # Three lines fit above a frame 40 pt down; the paragraph below meets its top.
        anchor = drawing + lines([f"Case {number}: anchor paragraph, line {k}"
                                  for k in (1, 2, 3)])
        return (label(number, what, new_page) + para(anchor)
                + para(run(f"Case {number}: the line below"), space=spacing(after=72)))

    def tb(number: str, what: str, drawing: str, new_page: bool = False) -> str:
        return block(number, f"floating, top and bottom, {what}", drawing, new_page)

    def in_line(number: str, what: str, n: int, turn: str,
                effects: tuple[float, float, float, float] = (0, 0, 0, 0),
                new_page: bool = False) -> str:
        picture = picture_run(inline_drawing(n, width, height, graphic_of(turn, False),
                                             effects=effects))
        content = (run(f"Case {number}: the line above") + line_break_run()
                   + run("Before the picture ") + picture + run(" after it.")
                   + line_break_run() + run(f"Case {number}: the line below it"))
        return (label(number, what, new_page) + para(content)
                + para(run(f"Case {number}: the paragraph below"), space=spacing(after=36)))

    def square(number: str, what: str, n: int, turn: str, new_page: bool = False,
               effects: tuple[float, float, float, float] = (0, 0, 0, 0)) -> str:
        text_of = wrap_text(int(number), 28)
        return (label(number, what, new_page)
                + para(floating(n, turn, wrap=wrap_square(), effects=effects) + run(text_of))
                + para(run(f"Case {number}: the paragraph below"), space=spacing(after=24)))

    def vml(number: str, what: str, n: int, extra: str, image_attrs: str = "",
            new_page: bool = False) -> str:
        picture = vml_floating("image1.png", f"t{n}", PATTERN_SIZE, n,
                               ("margin", TURNED_ACROSS), ("text", TURNED_DOWN), extra,
                               first=n == 15, image_attrs=image_attrs)
        # Not wrapped: the space after the anchor paragraph keeps the lines clear of it.
        return (label(number, what, new_page)
                + para(picture + run(f"Case {number}: the anchor paragraph"),
                       space=spacing(after=168))
                + para(run(f"Case {number}: the line below"), space=spacing(after=24)))

    body = "".join((
        tb("01", "rot 5400000 (90 degrees)", floating(1, ' rot="5400000"')),
        tb("02", "rot 1800000 (30 degrees)", floating(2, ' rot="1800000"')),
        tb("03a", "rot 16200000 (270 degrees)",
              floating(3, ' rot="16200000"'), True),
        tb("03b", "rot -5400000 (-90 degrees)", floating(4, ' rot="-5400000"')),
        tb("04a", "flipH", floating(5, ' flipH="1"'), True),
        tb("04b", "flipH and rot 1800000 (30 degrees)",
              floating(6, ' rot="1800000" flipH="1"')),
        tb("05", "flipV and rot 5400000 (90 degrees)",
              floating(7, ' rot="5400000" flipV="1"'), True),
        tb("06", 'a:srcRect l="10000" and flipH',
              floating(8, ' flipH="1"', True)),
        tb("07", 'a:srcRect l="10000" and rot 5400000 (90 degrees)',
              floating(9, ' rot="5400000"', True), True),
        in_line("08", "in line, rot 5400000, effectExtent t and b 457200 (36 pt)", 10,
                ' rot="5400000"', TURNED_EFFECTS),
        in_line("09", "in line, rot 5400000, effectExtent all 0", 11, ' rot="5400000"',
                new_page=True),
        in_line("10", "in line, rot 1800000 (30 degrees), effectExtent all 0", 12,
                ' rot="1800000"'),
        square("11", "floating, wrap square, rot 5400000 (90 degrees)", 13,
               ' rot="5400000"', True),
        square("12", "floating, wrap square, rot 1800000 (30 degrees)", 14,
               ' rot="1800000"'),
        vml("13", "VML, floating, not wrapped, flip:x;rotation:30", 15,
            ";flip:x;rotation:30", new_page=True),
        vml("14", 'VML, floating, not wrapped, cropleft "0.1" and flip:x', 16, ";flip:x",
            ' cropleft="0.1"'),
        # As Word saves a picture turned by 90 degrees.
        tb("15", "rot 5400000, effectExtent t and b 457200 (36 pt)",
           floating(17, ' rot="5400000"', effects=TURNED_EFFECTS), True),
        square("16", "floating, wrap square, rot 5400000, effectExtent t and b 457200 (36 pt)",
               18, ' rot="5400000"', effects=TURNED_EFFECTS),
    ))
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-picture-turned{suffix}",
        "Where Word draws a turned or mirrored picture of 144 x 72 pt, how large and which way "
        "round, and where lines go: DrawingML rot (30, 90, 270, -90 degrees), flipH, flipV and "
        "a crop with them, floating (wrap top and bottom or square, 72 pt from the margin, "
        "40 pt below the paragraph) and in line, effectExtent 0 and, turned by 90 degrees, the "
        "36 pt above and below that Word writes; VML "
        f"flip:x with rotation or cropleft; compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
        run_default_fonts=LIBERATION_FONTS,
        media=(PATTERN_PICTURE,),
        last_section=section(size=LETTER),
    )


# The angle from which a picture's frame is turned with it (#788): E-picture-turned shows the
# frame of 144 x 72 pt as it was at 30 degrees and turned at 90. In line, a line is 36 pt high
# or more with the frame as it was, 72 or more with it turned.
TURNED_ANGLES = (1, 30, 40, 44, 44.9, 45, 45.1, 46, 50, 60, 89, 91, 134, 135, 136, 150, 224, 225,
                 226, 314, 315, 316, -45, -46)


def picture_turned_angles() -> Doc:
    body = ""
    for n, angle in enumerate(TURNED_ANGLES, 1):
        turn = f' rot="{round(angle * 60000)}"'
        picture = picture_run(inline_drawing(
            n, 72, 36, drawing_picture("image1.png", 72, 36, turn=turn)))
        body += para(run(f"Case {n:02d}: in line, 72 x 36 pt, turned by {angle:g} degrees"),
                     keep_next=True, page_break_before=n > 1 and n % 6 == 1)
        body += para(run("Before ") + picture + run(" after"))
    return Doc(
        "E-picture-turned-angles",
        "The room a picture in line takes when it is turned by 1 to 316 degrees and by "
        "negative angles: from which angle on Word turns its frame",
        body + para(run("End of the document.")),
        media=(PATTERN_PICTURE,),
    )


# What a crop hides of an EMF or a WMF picture (#978): whether the PDF Word makes still holds the
# points of a line or a filled shape past the crop's edge. The PDF's paths tell the shapes of
# the drawing by their colours; both pictures hold the same one, 3600 x 1800 units, 20 to the
# point, and every frame keeps that scale, so that a point (x, y) stands x / 20 pt right of and
# y / 20 pt below the top left corner of the whole picture, which a crop puts to the left of its
# frame or above it. The edges are x = 1800 for one crop, x = 1080 and y = 450 for the other.
# On the grey page of a reference the polygon that others lie on is lighter than each of them.
CROP_SIZE = (3600, 1800)
CROP_LINE = 40  # The width of the lines; no point is nearer to an edge than 60.
CROP_SHAPES = (
    # (what both crops make of it, line or polygon, its colour, its points), in the order drawn
    ("crossing", "polygon", "80B0F0",
     ((400, 1020), (1480, 380), (2300, 860), (2060, 1640), (860, 1700))),
    ("crossing", "line", "E02020",
     ((180, 1500), (700, 240), (1240, 1160), (1640, 300), (2150, 980), (2750, 560),
      (3440, 1420))),
    ("hidden", "line", "20A040", ((1940, 120), (2560, 340))),
    ("hidden", "polygon", "E0A000", ((2760, 380), (3060, 90), (3380, 300))),
    ("visible", "line", "8020C0", ((1180, 1420), (1700, 1560))),
    ("visible", "polygon", "00A0C0", ((1500, 760), (1720, 1000), (1460, 1240))),
)
# What is cropped off the sides, in percent.
CROPS = (("not cropped", {}), ("the right half cropped off", {"r": 50}),
         ("the left 30 % and the upper 25 % cropped off", {"l": 30, "t": 25}))


def color_ref(color: str) -> int:
    """A colour RRGGBB as a COLORREF (0x00BBGGRR), as both formats write it."""
    return int.from_bytes(bytes.fromhex(color), "little")


def shapes_emf(shapes: tuple, size: tuple[int, int], more: tuple[bytes, ...] = ()) -> bytes:
    """A drawing as an EMF picture of size units, on a device of exactly 1440 pixels an inch,
    with the records GDI writes for short coordinates: shapes like CROP_SHAPES, then the records
    more, which may make one object, the next after the shapes'."""
    records = []
    for n, (_, kind, color, points) in enumerate(shapes, 1):
        if kind == "line":
            # EMR_CREATEPEN (38): index, PS_SOLID, width (x, y), colour.
            records.append(emf_record(38, struct.pack("<IIiiI", n, 0, CROP_LINE, 0,
                                                      color_ref(color))))
            draw = 87  # EMR_POLYLINE16
        else:
            # EMR_CREATEBRUSHINDIRECT, and the null pen, a stock object, for no outline.
            records += [emf_record(39, struct.pack("<IIII", n, 0, color_ref(color), 0)),
                        emf_record(37, struct.pack("<I", 0x80000008))]
            draw = 86  # EMR_POLYGON16
        xs, ys = zip(*points)
        records += [emf_record(37, struct.pack("<I", n)), emf_record(draw, struct.pack(
            f"<4iI{2 * len(points)}h", min(xs), min(ys), max(xs), max(ys), len(points),
            *itertools.chain(*points)))]
    return emf_file([*records, *more], *size, handles=len(shapes) + 1 + bool(more),
                    per_inch=1440, device=(14400, 14400, 254, 254))


def shapes_wmf(shapes: tuple, size: tuple[int, int], more: tuple[bytes, ...] = ()) -> bytes:
    """The drawing of shapes_emf() as a placeable WMF picture."""
    records = [wmf_record(0x02FA, 5, 0, 0, 0, 0)]  # META_CREATEPENINDIRECT PS_NULL, object 0
    for n, (_, kind, color, points) in enumerate(shapes, 1):
        words = color_ref(color) & 0xFFFF, color_ref(color) >> 16
        if kind == "line":
            records.append(wmf_record(0x02FA, 0, CROP_LINE, 0, *words))  # PS_SOLID
        else:
            records += [wmf_record(0x02FC, 0, *words, 0),  # META_CREATEBRUSHINDIRECT
                        wmf_record(0x012D, 0)]  # META_SELECTOBJECT the null pen
        records += [wmf_record(0x012D, n),
                    # META_POLYLINE or META_POLYGON: how many points, then each as x, y.
                    wmf_record(0x0325 if kind == "line" else 0x0324, len(points),
                               *itertools.chain(*points))]
    return wmf_file([*records, *more], *size, objects=len(shapes) + 1 + bool(more))


def picture_crop_metafile() -> Doc:
    media = (("image1.emf", shapes_emf(CROP_SHAPES, CROP_SIZE)),
             ("image2.wmf", shapes_wmf(CROP_SHAPES, CROP_SIZE)))
    body, n = "", 0
    for name, _ in media:
        for said, crop in CROPS:
            n += 1
            width = CROP_SIZE[0] / 20 * (100 - crop.get("l", 0) - crop.get("r", 0)) / 100
            height = CROP_SIZE[1] / 20 * (100 - crop.get("t", 0)) / 100
            sides = "".join(f' {side}="{percent * 1000}"' for side, percent in crop.items())
            body += labelled_case(n, f"{name[-3:].upper()}, {said}", space=spacing(before=6))
            body += para(picture_run(inline_drawing(n, width, height, drawing_picture(
                name, width, height, crop=f"<a:srcRect{sides}/>" if crop else ""))))
    shapes = {}
    for which, kind, color, points in CROP_SHAPES:
        shapes.setdefault(which, []).append(
            f"{kind} {color} " + " ".join(f"{x},{y}" for x, y in points))
    return Doc(
        "E-picture-crop-metafile",
        "Whether the PDF Word makes still holds the points of lines and filled polygons that a "
        "crop of an EMF or WMF picture in line hides: one drawing of 3600 x 1800 units, 20 to "
        "the point, in each format, not cropped, with the right half and with the left 30 % and "
        "the upper 25 % cropped off, always in the same scale. Its shapes, by colour, with "
        f"their points, lines {CROP_LINE} units wide, polygons without an outline: "
        + "; ".join(f"{said} {' and '.join(shapes[which])}" for which, said in (
            ("crossing", "crossing every edge,"), ("hidden", "hidden by both crops,"),
            ("visible", "visible in both,"))),
        body + para(run("End of the document.")),
        run_default_fonts=LIBERATION_FONTS,
        media=media,
    )


# The font Word takes for one that is missing (#843). Word's references show two cases: the
# other name the font table gives (w:altName; Calibri for Public Sans in
# tests/corpus/business/form-gsa-dira-dias-template), and Times New Roman for a font of unknown
# design (w:family auto; Helvetica Neue in contract-hhs-teaming-agreement). Every font here but
# the names of real ones is invented, one for each case, and no two cases give the same other
# name. The PDF comes from the copy Word saves first, and Word may write another name of its own
# into an entry: in the re-saved copies of those two documents it did so for two of the three
# missing fonts whose entries have no w:sig (one of the two shared its other name with the
# third), and for none with one. So the entries here have a w:sig unless the label says
# otherwise, and the re-saved copy's font table is read beside the PDF's fonts.
MISSING_SAMPLE = "ABCXYZ 0123456789 mill"
CYRILLIC_SAMPLE = "АБВГДЖЩ 0123456789 жщю"
CHINESE_SAMPLE = "中文字体测试 ABC 0123456789"
PANOSE = {
    "Arial": "020B0604020202020204", "Times New Roman": "02020603050405020304",
    "Courier New": "02070309020205020404", "Calibri": "020F0502020204030204",
    "Georgia": "02040502050405020303", "Comic Sans MS": "030F0702030302020204",
    "no font (all 0)": "00000000000000000000",
}


# The Unicode ranges and code pages (w:sig) of a font of each character set: Latin; Cyrillic
# besides; Chinese besides; the code page of symbols.
SIGNATURES = {
    "00": ("00000003", "00000000", "00000001"), "CC": ("00000203", "00000000", "00000005"),
    "86": ("00000003", "08000000", "00040001"), "02": ("00000000", "00000000", "80000000"),
}


def font_entry(family: str | None = None, pitch: str | None = "variable", *,
               alt: str | None = None, panose: str | None = None,
               charset: str | None = "00", sig: bool = True) -> str:
    """The children of a w:font in the order of CT_Font."""
    values = (("altName", alt), ("panose1", panose and PANOSE[panose]), ("charset", charset),
              ("family", family), ("pitch", pitch))
    usb0, usb1, csb0 = SIGNATURES[charset or "00"]
    return "".join(f'<w:{name} w:val="{attr(value)}"/>' for name, value in values
                   if value is not None) + (
        f'<w:sig w:usb0="{usb0}" w:usb1="{usb1}" w:usb2="00000000" w:usb3="00000000" '
        f'w:csb0="{csb0}" w:csb1="00000000"/>' if sig else "")


def said_of(family: str | None, pitch: str | None) -> str:
    return f"w:family {family or 'not written'}, w:pitch {pitch or 'not written'}"


def missing_font_cases() -> list[tuple[str, str | None, str | None, str]]:
    """(what the label says, the font's name or None for an invented one, the children of its
    entry or None for no entry, the text)."""
    cases: list[tuple[str, str | None, str | None, str]] = []

    def add(said: str, entry: str | None, name: str | None = None,
            sample: str = MISSING_SAMPLE) -> None:
        cases.append((said, name, entry, sample))

    # The design the table gives.
    for family in ("swiss", "roman", "modern", "script", "decorative", "auto"):
        for pitch in ("variable", "fixed", "default"):
            add(said_of(family, pitch), font_entry(family, pitch))
    add(said_of(None, "variable"), font_entry(None))
    add(said_of("swiss", None), font_entry("swiss", None))
    add(said_of("swiss", "variable") + ", no w:charset", font_entry("swiss", charset=None))
    for family in ("swiss", "roman", "modern", "script", "decorative", "auto"):
        add(said_of(family, "variable") + ", no w:sig", font_entry(family, sig=False))
    add(said_of("auto", "default") + ", no w:sig", font_entry("auto", "default", sig=False))
    add("an empty entry", "")
    add("no entry in the font table", None)
    # Another name beside the design.
    for family, alt, sig in (
            ("roman", "Arial", True), ("swiss", "Times New Roman", True),
            ("swiss", "Courier New", True), ("swiss", "Other Face {}", True),
            ("roman", "Other Face {}", True), ("auto", "Other Face {}", True),
            ("auto", "Calibri", True), ("auto", "Other Face {},Arial", True),
            ("auto", "Other Face {}, Arial", True), ("auto", "Arial,Courier New", True),
            ("swiss", "Other Face {};Courier New", True), ("auto", "Georgia", False),
            ("roman", "Verdana", False), ("swiss", "Other Face {}", False)):
        alt = alt.format(f"{len(cases) + 1:02d}")
        add(f'{said_of(family, "variable")}, w:altName "{alt}"' + ("" if sig else ", no w:sig"),
            font_entry(family, alt=alt, sig=sig))
    # The shape PANOSE describes, of a font Windows has.
    for family, of in (
            ("swiss", "Arial"), ("swiss", "Times New Roman"), ("swiss", "Calibri"),
            ("roman", "Arial"), ("roman", "Georgia"), ("auto", "Arial"),
            ("auto", "Times New Roman"), ("auto", "Courier New"), ("script", "Comic Sans MS"),
            ("auto", "no font (all 0)"), (None, "Arial")):
        add(f'{said_of(family, "variable")}, w:panose1 of {of}', font_entry(family, panose=of))
    # The character set, and text the font may not have.
    for family, charset in (("swiss", "CC"), ("roman", "CC"), ("swiss", "00"), ("roman", "00"),
                            ("auto", "00")):
        add(f'{said_of(family, "variable")}, w:charset {charset}, Cyrillic text',
            font_entry(family, charset=charset), sample=CYRILLIC_SAMPLE)
    add("no entry in the font table, Cyrillic text", None, sample=CYRILLIC_SAMPLE)
    add(said_of("swiss", "variable") + ", w:charset 02 (symbol)", font_entry("swiss", charset="02"))
    # Names of real fonts, as other systems and PDF converters write them.
    for name in ("Helvetica", "Helvetica Neue", "Times", "Courier", "Open Sans", "Roboto",
                 "Arial Italic", "ArialMT", "Arial-BoldMT", "TimesNewRomanPSMT", "Calibri-Bold",
                 "Myriad Pro"):
        add(f'"{name}", no entry in the font table', None, name)
    for name, family in (("Arial Bold", "roman"), ("Helvetica LT", "swiss"),
                         ("Times LT", "roman"), ("Times New Roman Bold", "swiss")):
        add(f'"{name}", {said_of(family, "variable")}', font_entry(family), name)
    # East Asian text.
    for family, pitch, charset in (("auto", "variable", "86"), ("modern", "fixed", "86"),
                                   ("swiss", "variable", "86"), ("roman", "variable", "86"),
                                   ("swiss", "variable", "00")):
        add(f"{said_of(family, pitch)}, w:charset {charset}, Chinese text",
            font_entry(family, pitch, charset=charset), sample=CHINESE_SAMPLE)
    add(said_of("auto", "variable") + ', w:charset 86, w:altName "宋体", Chinese text',
        font_entry("auto", alt="宋体", charset="86"), sample=CHINESE_SAMPLE)
    add("no entry in the font table, Chinese text", None, sample=CHINESE_SAMPLE)
    return cases


# What decides between Calibri and Times New Roman for a missing font (#906). In
# E-missing-fonts Word draws a font with w:family auto and w:pitch default in Calibri; in
# business/contract-hhs-teaming-agreement it draws Helvetica Neue, with the same entry, in
# Times New Roman. That document differs in the font's name, the theme (Calibri and Cambria,
# none in E-missing-fonts), the default font (Arial, not Calibri) and the mode (14, not 15).
MISSING_THEMES = {
    # The end of the document's name: the theme's major and minor font, the default font.
    "bare": (None, "Calibri"),
    "bare-georgia": (None, "Georgia"),
    "theme": (("Calibri", "Cambria"), "Calibri"),
    "theme-arial": (("Calibri", "Cambria"), "Arial"),
    "theme-georgia": (("Georgia", "Verdana"), "Calibri"),
}
# A symbol font Windows does not have, by three names: does Word draw it as one by its name
# alone? Two of the documents ask, since a document has one entry for a font: what the label
# says, and the entry.
DINGBATS = ("ZapfDingbats", "Zapf Dingbats", "ITC Zapf Dingbats")
DINGBATS_ENTRIES = {
    "bare": ("no entry in the font table", None),
    "bare-georgia": ("w:charset 00, the entry of case 04", font_entry("auto", "default")),
}


def missing_fonts_by_theme(which: str, mode: int) -> Doc:
    theme, default = MISSING_THEMES[which]
    plain = font_entry("auto", "default", sig=False)
    cases = [
        (f"{said_of('auto', 'default')}, no w:sig", "Absent Face A", plain),
        ("the same entry", "Helvetica Neue", plain),
        ("the same entry", "Noto Sans Symbols", plain),
        ("the same entry with w:sig", "Absent Face B", font_entry("auto", "default")),
        (said_of("swiss", "variable"), "Absent Face C", font_entry("swiss")),
        (said_of("roman", "variable"), "Absent Face D", font_entry("roman")),
        ("no entry in the font table", "Absent Face E", None),
        ("no entry in the font table", "Noto Sans Display", None),
        (f"w:altName \"Calibri\", {said_of('auto', 'default')}", "Absent Face F",
         font_entry("auto", "default", alt="Calibri")),
    ]
    dingbats = ""
    if which in DINGBATS_ENTRIES:
        said, entry = DINGBATS_ENTRIES[which]
        cases += [(said, name, entry) for name in DINGBATS]
        dingbats = (", and ZapfDingbats, Zapf Dingbats and ITC Zapf Dingbats "
                    + ("with one of the Latin character set" if entry else "without one"))
    body = "".join(labelled_case(n, f'"{name}", {said}') + para(run(MISSING_SAMPLE, name))
                   for n, (said, name, _) in enumerate(cases, 1))
    said_theme = f"a theme of {theme[0]} and {theme[1]}" if theme else "no theme part"
    return Doc(
        f"E-missing-fonts-{which}{'' if mode == 15 else f'-{mode}'}",
        f"The font Word takes for a missing one in a document with {said_theme} and {default} "
        "as the default font: Helvetica Neue, Noto Sans Symbols and invented names with the "
        f"same font table entry, and names without an entry{dingbats}; in compatibility mode "
        f"{mode}",
        body + para(run("End of the document.")),
        mode=mode,
        theme=theme is not None,
        theme_latin_fonts=theme,
        run_default_fonts=" ".join(f'w:{slot}="{default}"'
                                   for slot in ("ascii", "hAnsi", "eastAsia", "cs")),
        font_entries=tuple((name, entry) for _, name, entry in cases),
    )


def missing_fonts() -> Doc:
    body, entries = "", []
    for n, (said, name, entry, sample) in enumerate(missing_font_cases(), 1):
        name = name or f"Absent Face {n:02d}"
        entries.append((name, entry))
        body += labelled_case(n, said) + para(run(sample, name))
    return Doc(
        "E-missing-fonts",
        "The font Word takes for one that is missing, by what the font table says of it: "
        "w:family and w:pitch, w:altName, w:panose1, w:charset, or no entry at all; with Latin, "
        "Cyrillic and Chinese text, in fonts of invented names and in names of real fonts that "
        "other systems and PDF converters write; labels in Calibri",
        body,
        font_entries=tuple(entries),
    )


# Lines of a list label and an inline picture, and lines of several low pictures (#845).
LABEL_SIZES = (11, 12, 20)
LOW_PICTURES = (5, 9, 10, 12, 14, 20)
LOW_MEDIA = (("image1.png", grey_png(96, 16)),)


def low_picture(n: int, height: float, across: float = 72, size: float | None = None) -> str:
    """An inline picture in a run of its own, of this size when one is given."""
    return picture_run(inline_drawing(n, across, height,
                                      drawing_picture("image1.png", across, height)),
                       props_of(None, size))


def label_picture_line(mode: int) -> Doc:
    numbering = "".join(
        abstract_num(k, f"5C3A02{k:02X}", [label_level(props_of(None, size))])
        for k, size in enumerate(LABEL_SIZES))
    numbering += "".join(num(k + 1, k) for k in range(len(LABEL_SIZES)))
    body, n, pictures = "", 0, 0
    for in_cell in (False, True):
        for k, size in enumerate(LABEL_SIZES):
            for height in LOW_PICTURES:
                n += 1
                pictures += 1
                where = "in a cell" if in_cell else "in the body"
                item = para(low_picture(pictures, height), list_item=(k + 1, 0), keep_next=True)
                body += labelled_case(n, f"{where}, a label of {size} pt, a picture {height} pt "
                                         "tall and no text")
                if in_cell:
                    item = rule_table([[cell(item, width(TEXT_W // 2, "dxa"))]], [TEXT_W // 2],
                                      tbl_w=(TEXT_W // 2, "dxa"), fixed=True)
                body += item + para(run(f"After case {n:02d}."))
    # Two pictures of 200 pt fill a line of 451 pt.
    for height in (5, 10, 14):
        for said, gap in (("that wrap, two to a line", ""),
                          ("each but the last before a line break", line_break_run())):
            n += 1
            content = gap.join(low_picture(pictures + k, height, 200) for k in range(1, 5))
            pictures += 4
            body += labelled_case(n, f"four pictures {height} pt tall {said}")
            body += para(content, keep_next=True) + para(run(f"After case {n:02d}."))
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-label-picture-line{suffix}",
        "How tall Word makes a line that holds a list label of 11, 12 or 20 pt and an inline "
        "picture 5 to 20 pt tall and no text, in the body and in a table cell, and lines of "
        "several low pictures that wrap or end with a line break; Liberation Sans 11 pt; in "
        f"compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
        numbering=numbering,
        run_default_fonts=LIBERATION_FONTS,
        media=LOW_MEDIA,
    )


# Multiple line spacing where several sizes make the line (#859): two pictures in runs of other
# sizes, a picture whose run and paragraph mark have other sizes or beside text of another one,
# a picture taller than its font's ascent and lower than its empty line, and text lowered
# further than its font's ascent. One picture of the text's size is in E-line-multiple-picture.
MIXED_LINES = (240, 276, 480)
MIXED_PICTURES = (
    # (the first picture's height and its run's size, the second's)
    ((12, 36), (40, 11)), ((40, 36), (12, 11)), ((40, 11), (12, 36)), ((12, 11), (16, 36)),
)
# (what the label says, the picture's height, its run's size, the paragraph mark's, the text
# beside it)
SINGLE_PICTURES = (
    ("picture 12 pt tall (run 11 pt), mark 36 pt", 12, 11, 36, ""),
    ("picture 12 pt tall (run 36 pt), mark 11 pt", 12, 36, 11, ""),
    ("picture 11 pt tall (run 11 pt), mark 11 pt", 11, 11, 11, ""),
    ("picture 40 pt tall (run 36 pt), text 11 pt", 40, 36, 11, "Hxgp"),
)
LOWERED = 14


def line_multiple_mixed(mode: int) -> Doc:
    body, n, pictures = "", 0, 0

    def add(said: str, content: str, value: int, mark: str | None = None) -> None:
        nonlocal body, n
        n += 1
        body += labelled_case(n, f"w:line {value} auto ({value / 240:g} lines), {said}")
        body += para(content, space=spacing(line=("auto", value)), keep_next=True, mark=mark)
        body += para(run(f"After case {n:02d}."))

    for value in MIXED_LINES:
        for first, second in MIXED_PICTURES:
            content = low_picture(pictures + 1, first[0], size=first[1])
            content += low_picture(pictures + 2, second[0], size=second[1])
            pictures += 2
            add(f"pictures {first[0]} pt tall (run {first[1]} pt), {second[0]} pt tall "
                f"(run {second[1]} pt)", content, value)
        for said, height, size, mark, beside in SINGLE_PICTURES:
            pictures += 1
            content = low_picture(pictures, height, size=size)
            if beside:
                content += styled_run(beside, props_of(None, 11))
            add(said, content, value, props_of(None, mark))
        for font in ("Liberation Sans", "Times New Roman"):
            family = props_of(font)
            low = f'{family}<w:position w:val="{-half_points(LOWERED)}"/>'
            for said, props, mark in (
                    ("not lowered (to compare)", family, family),
                    (f"lowered {LOWERED} pt", low, family),
                    (f"lowered {LOWERED} pt with its mark", low, low)):
                add(f"{font} 11 pt, {said}", styled_run("Hxgp", props), value, mark)
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-line-multiple-mixed{suffix}",
        "How tall Word makes lines of 1, 1.15 and 2 lines that hold two inline pictures of other "
        "heights in runs of 11 and 36 pt, one picture with its run, the paragraph mark or the "
        "text beside it of another size, or text lowered by w:position further than its font's "
        f"ascent; Liberation Sans 11 pt; in compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
        run_default_fonts=LIBERATION_FONTS,
        media=LOW_MEDIA,
    )


# Double, thick and heavy underlines at more sizes and in more fonts (#798). E-underline and
# E-underline-24 show them at 11 and 24 pt in Calibri alone.
UNDERLINE_SIZES = (6, 8, 9, 10, 12, 14, 16, 18, 20, 28, 36, 48, 72)
UNDERLINE_KINDS = ("double", "thick", "wavyDouble")
HEAVY_KINDS = ("dottedHeavy", "dashedHeavy", "dashLongHeavy", "dashDotHeavy",
               "dashDotDotHeavy", "wavyHeavy")
# The space after each sample, in points, which keeps its strokes off the next label.
UNDERLINE_ROOM = 18


def underline_sizes() -> Doc:
    body, n = "", 0

    def add(said: str, kinds: tuple[str, ...], font: str, size: float) -> None:
        nonlocal body, n
        n += 1
        plain = props_of(font, size)
        samples = styled_run(" ", plain).join(
            styled_run("Hxg", plain + underline_props(kind)) for kind in kinds)
        body += labelled_case(n, f"{said} at {size} pt in {font}")
        body += para(samples, space=spacing(after=UNDERLINE_ROOM))

    three = ", ".join(UNDERLINE_KINDS)
    for size in UNDERLINE_SIZES:
        add(three, UNDERLINE_KINDS, "Calibri", size)
    for font in ("Liberation Sans", "Noto Sans"):
        for size in (11, 24, 48):
            add(three, UNDERLINE_KINDS, font, size)
    for size in (8, 16, 36):
        for kinds in (HEAVY_KINDS[:3], HEAVY_KINDS[3:]):
            add(", ".join(kinds), kinds, "Calibri", size)
    for kind in ("double", "thick"):
        n += 1
        body += labelled_case(n, f"{kind} across runs of 11, 24 and 11 pt in Calibri")
        body += para("".join(styled_run(value, props_of("Calibri", size) + underline_props(kind))
                             for value, size in (("Hxg", 11), ("Hxg", 24), ("Hxg", 11))),
                     space=spacing(after=UNDERLINE_ROOM))
    return Doc(
        "E-underline-sizes",
        "Where Word draws double, thick and double wave underlines and how thick, at 6 to 72 pt "
        "in Calibri and at 11, 24 and 48 pt in Liberation Sans and Noto Sans; the heavy kinds at "
        "8, 16 and 36 pt; double and thick underline across runs of 11 and 24 pt",
        body,
    )


# Two readings the references of batch 14 leave open (#740): whether a line ends inside a run of
# a symbol font longer than a line, and in which font Word draws Greek and Cyrillic of a run
# with w:hint eastAsia.
def symbol_run_long() -> Doc:
    words = "ABC xyz 0123 !?& "
    cases = [
        ("a run of the symbol font with spaces, longer than two lines", "", words * 11, True),
        ("the same after a word in Calibri", "Before ", words * 11, True),
        ("a run that fits on a line of its own, after a word in Calibri", "Here is some text before ",
         words * 4, True),
        ("a run of the symbol font without spaces, longer than two lines", "",
         words.replace(" ", "") * 12, True),
        ("the text of case 01 in Noto Sans (to compare)", "", words * 11, False),
    ]
    body = "".join(
        labelled_case(n, said) + para((run(before) if before else "")
                                      + run(value.rstrip(), SYMBOL_FONT if symbol else "Noto Sans"))
        for n, (said, before, value, symbol) in enumerate(cases, 1))
    return Doc(
        "E-symbol-run-long",
        "Where Word ends the lines of a run in a symbol font (Officewright Test Symbol) that is "
        "longer than a line, with and without spaces, alone and after a word in Calibri, and of "
        "the same text in Noto Sans",
        body,
    )


HINT_TEXT = "Ελληνικά Кириллица"


def hint_east_asian_font() -> Doc:
    body = ""
    n = 0
    for east in ("SimSun", "Malgun Gothic", "Times New Roman"):
        for hint in ("eastAsia", None):
            n += 1
            slots = {"ascii": "Calibri", "hAnsi": "Calibri", "eastAsia": east, "cs": "Calibri"}
            if hint:
                slots["hint"] = hint
            said = f'w:hint="{hint}"' if hint else "no w:hint"
            body += labelled_case(n, f'w:eastAsia="{east}", {said}')
            body += para(slot_run(HINT_TEXT, slots))
    return Doc(
        "E-hint-east-asian-font",
        "The font and the width in which Word draws Greek and Cyrillic text of a run with and "
        "without w:hint eastAsia whose East Asian font is SimSun, Malgun Gothic or Times New "
        "Roman and whose other fonts are Calibri",
        body,
    )


# Footnotes beside the text that goes on (#901). As in the other footnote documents, the page
# holds 697.9 pt; the lines of the text are exactly 12 pt tall and those of the notes exactly
# 13 pt, so that only the separators, a line of the 11 pt default text (about 13.4 pt), depend
# on a font.
NOTE_LINE_13, NOTE_SEPARATOR = 13, 13.4
# The table of E-footnote-rest-header-rows: a first row of three lines of 18 pt and a second of
# one line, each with a border of 0.5 pt above it.
HEADER_LINE, HEADER_LINES = 18, 3
FIRST_ROWS = HEADER_LINE * HEADER_LINES + 12 + 2 * 0.5
# (lines of the note, whether the first row is a header row). The first page holds 8 lines of
# the note and 6 pt more, the second 52 and nothing else, and the third the rest: 49, 48 and
# 46 lines leave 47.5, 60.5 and 86.5 pt beside them, where the header row takes 54.5 pt.
REST_HEADER_CASES = [(109, True), (108, True), (106, True), (109, False)]
REST_FIRST_PAGE = 8


def footnote_rest_header_rows(mode: int = 15) -> Doc:
    room = NOTE_SEPARATOR + REST_FIRST_PAGE * NOTE_LINE_13 + 6
    body, footnotes = "", []
    for n, (count, header) in enumerate(REST_HEADER_CASES, 1):
        name = "repeated header row" if header else "first row, not repeated"
        first = para(lines([f"Case {n:02d} {name}, line {k}"
                            for k in range(1, HEADER_LINES + 1)]),
                     space=spacing(line=("exact", HEADER_LINE)), widow_control=False)
        second = page_para(run(f"Case {n:02d} row 2 holds a reference") + note_reference(n),
                           widow_control=False)
        third = page_para(lines([f"Case {n:02d} row 3, line {k}" for k in range(1, 7)]),
                          widow_control=False)
        rows = [([cell(first)], "<w:tblHeader/>") if header else [cell(first)],
                [cell(second)], [cell(third)]]
        body += (page_para(run(f"Case {n:02d}: a {count}-line note from row 2; "
                               + ("row 1 repeats as a header row" if header
                                  else "row 1 is no header row")),
                           page_break_before=n > 1)
                 + spacer(round(BODY_HEIGHT - 12 - FIRST_ROWS - room, 2))
                 + rule_table(rows, [TEXT_W], tbl_w=(TEXT_W, "dxa"), fixed=True)
                 + page_para(run(f"Case {n:02d}: the line after the table")))
        footnotes.append(note(note_lines(f"Footnote {n}", count), widow_control=False,
                              space=spacing(line=("exact", NOTE_LINE_13))))
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-footnote-rest-header-rows{suffix}",
        "A table whose second row references a footnote that goes on over the next two pages, "
        "the first of them full of it: whether the rows after it go on beside the rest of the "
        "note, and below a repeated header row, where the rest leaves less than the header "
        "row, the header row alone, and the header row and two lines; and without a header "
        f"row; in compatibility mode {mode}",
        body + page_para(run("End of the document.")),
        footnotes=tuple(footnotes),
        mode=mode,
    )


# The cases of E-footnote-whole-then-line: (lines of the note, the room in points that the
# reference line, the separator and the whole note leave, widow control of the paragraph).
WHOLE_NOTE_CASES = [(4, 6, True), (4, 6, False), (4, 18, True), (1, 6, True)]


def footnote_whole_then_line(mode: int = 15) -> Doc:
    body, footnotes = "", []
    for n, (count, left, widow) in enumerate(WHOLE_NOTE_CASES, 1):
        br = line_break_run()
        three = page_para(
            run(f"Case {n:02d} paragraph, line 1") + br
            + run(f"Case {n:02d} paragraph, line 2 holds a reference") + note_reference(n) + br
            + run(f"Case {n:02d} paragraph, line 3"),
            widow_control=None if widow else False)
        body += (page_para(run(f"Case {n:02d}: a {count}-line note that leaves {left} pt below "
                               f"line 2 of 3, widow control {'on' if widow else 'off'}"),
                           page_break_before=n > 1)
                 + spacer(round(BODY_HEIGHT - 3 * 12 - NOTE_SEPARATOR
                                - count * NOTE_LINE_13 - left, 2))
                 + three
                 + tall_line(f"Case {n:02d}: after the paragraph, a line 48 pt tall"))
        footnotes.append(note(note_lines(f"Footnote {n}", count),
                              space=spacing(line=("exact", NOTE_LINE_13))))
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-footnote-whole-then-line{suffix}",
        "A footnote from the second of three lines that fits whole below it with 6 pt left, "
        "less than the third line: whether Word cuts the note to keep the third line, moves "
        "the paragraph or lets the third line go on alone, with and without widow control; "
        "with room for the third line, and with a note of one line, which cannot be cut; in "
        f"compatibility mode {mode}",
        body + page_para(run("End of the document.")),
        footnotes=tuple(footnotes),
        mode=mode,
    )


# The height of a line that holds an East Asian font (#897). Every line but the case's own is
# Times New Roman 12 pt in single spacing, the label above the case and the line after it, so
# that the room above and below the baseline can be read apart. A line break has the font and
# the size of its line, which it would else make taller.
BALLOT_BOX, SQUARE = "\u2610", "\u25a1"
LINE_LATIN, LINE_CJK = "Hxgy 0123", "\u4e00\u5341\u56fd\u65e5"
EAST_ASIAN_LINE_FONTS = ("MS Gothic", "SimSun", "Yu Gothic")
# The document grid of the second section: one line of Times New Roman 12 pt (13.8 pt) fits
# into its 15 pt, one 1.3 times its size (15.6 pt) does not.
EAST_ASIAN_GRID = '<w:docGrid w:type="lines" w:linePitch="300"/>'
# The least heights of lines (w:lineRule atLeast) of a font that is 1 em high and whose lines
# Word makes 1.3 em high: one between the two, which tells which of them it is compared with,
# and one above both.
EAST_ASIAN_LEAST = {12: (14, 20), 24: (28, 40)}


def east_asian_line_cases(grid: bool) -> list[tuple]:
    """(label, font, sample or "" for an empty paragraph, the first lines of three that hold the
    sample, size in points), and for a least height of the lines that one after these; in the
    grid only the cases of MS Gothic."""
    cases: list[tuple] = []
    where = " on the grid" if grid else ""
    for size in (12, 24):
        cases.append((f"{size} pt{where}, Times New Roman alone", None, "", 0, size))
        samples = [("MS Gothic", BALLOT_BOX, "a ballot box")]
        if not grid:
            samples += [(font, SQUARE, "a square") for font in EAST_ASIAN_LINE_FONTS]
        for font, sample, what in samples:
            for held, lines_ in ((1, "line 1"), (3, "lines 1 to 3")):
                cases.append((f"{size} pt{where}, {what} in {font} in {lines_}",
                              font, sample, held, size))
        for font in EAST_ASIAN_LINE_FONTS[:1] if grid else EAST_ASIAN_LINE_FONTS:
            for sample, what in ((LINE_LATIN, "Latin"), (LINE_CJK, "Han")):
                cases.append((f"{size} pt{where}, only {what} text in {font}",
                              font, sample, 0, size))
    for size, least in () if grid else EAST_ASIAN_LEAST.items():
        for font in EAST_ASIAN_LINE_FONTS[:2]:
            cases.append((f"{size} pt, an empty paragraph in {font}", font, "", 0, size))
            cases += [(f"{size} pt, only Han text in {font}, lines of at least {points} pt",
                       font, LINE_CJK, 0, size, points) for points in least]
    return cases


def line_east_asian_fonts(mode: int = 15) -> Doc:
    times = dict.fromkeys(("ascii", "hAnsi", "eastAsia", "cs"), "Times New Roman")

    def case(n: int, font: str | None, sample: str, held: int, size: float,
             least: float | None = None) -> str:
        slots = dict.fromkeys(("ascii", "hAnsi", "eastAsia", "cs"), font or "")
        slots["hint"] = "eastAsia"
        alone = font is not None and held == 0
        content = []
        for k in range(1, 4):
            here = slot_run(sample, slots, size=size) if alone or k <= held else ""
            content.append(here if alone else here + slot_run(f" line {k}", times, size=size))
        # The paragraph mark is in the last line, so it has the font of the line's text.
        mark = rpr(font if alone else "Times New Roman", size)
        content = f"<w:r>{mark}<w:br/></w:r>".join(content) if sample or font is None else ""
        return (para(content, keep_next=True, keep_lines=True,
                     space=spacing(line=("atLeast", least)) if least else "",
                     mark=mark.removeprefix("<w:rPr>").removesuffix("</w:rPr>"))
                + para(run(f"After case {n:02d}.")))

    plain, on_grid = east_asian_line_cases(False), east_asian_line_cases(True)
    body = ""
    for n, (label, *values) in enumerate(plain + on_grid, 1):
        body += labelled_case(n, label) + case(n, *values)
        if n == len(plain):
            body += para(run("The next section has a document grid of lines of 15 pt."),
                         sect=section())
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-line-east-asian-fonts{suffix}",
        "The height of lines of single spacing that hold MS Gothic, SimSun or Yu Gothic, a "
        "ballot box or a square beside Times New Roman in the first line of three or in all, "
        "and lines of nothing else, an empty paragraph, and lines of at least 14 and 20 or 28 "
        "and 40 pt, at 12 and 24 pt, and those of MS Gothic on a document "
        "grid of lines of 15 pt: how much taller than the font the line is, and how much of "
        f"it is above the baseline; in compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
        run_default_fonts=" ".join(f'w:{slot}="{font}"' for slot, font in times.items()),
        run_default_size=12,
        last_section=section(grid=EAST_ASIAN_GRID),
    )


# The height of a line that holds white space in a font with higher lines than its text (#1050).
# The text is Times New Roman 12 pt, whose lines are 13.8 pt high; a line of Noto Sans is 16.3
# pt high and one of Lucida Sans Unicode 18.4 pt (1.5369 em, measured in Word). Every case is a
# paragraph of three lines between its label and the line after it, or one of a single line: how
# far apart the text around the white space is tells its height.
SPACE_FONTS = ("Lucida Sans Unicode", "Noto Sans")
NO_BREAK_SPACE, EN_SPACE = "\u00a0", "\u2002"
# What stands in the font, by the words of the label: the line it is in, and that line's pieces,
# in turn in the text's font and in the other. None is a tab character.
SPACES_IN_LINE: dict[str, tuple] = {
    "the letter x in line 2": (2, "Hxgy line 2 ", "x", " goes on"),
    "one space inside line 2": (2, "Hxgy line 2", " ", "goes on"),
    "three spaces inside line 2": (2, "Hxgy line 2", "   ", "goes on"),
    "one no-break space inside line 2": (2, "Hxgy line 2", NO_BREAK_SPACE, "goes on"),
    "one tab inside line 2": (2, "Hxgy line 2", None, "goes on"),
    "one en space inside line 2": (2, "Hxgy line 2", EN_SPACE, "goes on"),
    "a space on either side of a word in line 2": (2, "Hxgy line 2", " ", "goes", " ", "on"),
    "one space at the start of line 2": (2, "", " ", "Hxgy line 2"),
    "one space at the end of line 2, before a line break": (2, "Hxgy line 2", " "),
    "line 2 of three spaces alone": (2, "", "   "),
    "three spaces at the end of line 3, before the paragraph mark": (3, "Hxgy line 3", "   "),
}
ONE_LETTER, ONE_SPACE = list(SPACES_IN_LINE)[:2]
# A word that does not fit beside "Hxgy line 2", so that the line ends at the space before it.
WRAPPED_WORD = "x" * 70
# The words of a note of 10 pt over three lines and part of a fourth, and after which of them
# the space of 9.5 pt stands, in the middle of line 2: as in footnote 2 of tests/corpus/business/
# form-ec-state-aid-notification-bg.docx, where Word's reference shows lines of 11.5 pt.
NOTE_WORDS, WORDS_BEFORE_SPACE = [f"word{k:02d}" for k in range(1, 46)], 20


def space_font_lines(held: tuple | None, font: str = "", size: float = 12, *,
                     break_font: str | None = None, in_note: bool = False) -> str:
    """The runs of three lines, held in one of them (SPACES_IN_LINE); break_font is that of the
    line break after line 2. In a note, whose style has another size, each run names the text's
    font and size, and a space follows the note's mark."""
    times = ("Times New Roman", 12) if in_note else (None, None)
    out = []
    for k in (1, 2, 3):
        first = " " if in_note and k == 1 else ""
        pieces = held[1:] if held and held[0] == k else (f"{first}Hxgy line {k}",)
        for at, piece in enumerate(pieces):
            other = (font, size) if at % 2 else times
            if piece != "":
                out.append(tab(*other) if piece is None else run(piece, *other))
        if k < 3:
            other = (break_font, 12) if break_font and k == 2 else times
            out.append(f"<w:r>{rpr(*other)}<w:br/></w:r>")
    return "".join(out)


def space_font_cases() -> tuple[list[tuple[str, str]], list[str]]:
    """(label, the case's paragraph) of E-line-space-fonts, and the document's footnotes."""
    kept = {"keep_next": True, "keep_lines": True}
    cases, notes = [("Times New Roman alone", para(space_font_lines(None), **kept))], []
    for font in SPACE_FONTS:
        mark = rpr(font, 12).removeprefix("<w:rPr>").removesuffix("</w:rPr>")
        cases += [(f"{font}, {what}", para(space_font_lines(held, font), **kept))
                  for what, held in SPACES_IN_LINE.items()]
        cases += [
            (f"{font}, one space where line 2 wraps",
             para(run("Hxgy line 1") + line_break_run() + run("Hxgy line 2") + run(" ", font, 12)
                  + run(WRAPPED_WORD), **kept)),
            (f"{font}, the line break after line 2",
             para(space_font_lines(None, break_font=font), **kept)),
            (f"{font}, the paragraph mark after line 3",
             para(space_font_lines(None), mark=mark, **kept)),
            (f"{font}, a paragraph of three spaces alone", para(run("   ", font, 12), **kept)),
            (f"{font}, the mark of an empty paragraph", para(mark=mark, **kept)),
        ]
        cases += [(f"{font}, {what}, lines of 1.5",
                   para(space_font_lines(SPACES_IN_LINE[what], font),
                        space=spacing(line=("auto", 360)), **kept))
                  for what in (ONE_LETTER, ONE_SPACE)]
        for what in (ONE_LETTER, ONE_SPACE):
            notes.append(note(space_font_lines(SPACES_IN_LINE[what], font, in_note=True)))
            cases.append((f"{font}, {what} of a footnote",
                          para(run("The text that holds the reference")
                               + note_reference(len(notes)), **kept)))
    # The same font in another size: whether the size of white space counts where its font does
    # not.
    cases += [(f"Times New Roman 24 pt, {what}",
               para(space_font_lines(SPACES_IN_LINE[what], "Times New Roman", 24), **kept))
              for what in list(SPACES_IN_LINE)[:5]]
    lucida = attr(SPACE_FONTS[0])
    before, after = NOTE_WORDS[:WORDS_BEFORE_SPACE], NOTE_WORDS[WORDS_BEFORE_SPACE:]
    for what, piece in (("one space", " "), ("the letter x", "x")):
        notes.append(note(
            run(" " + " ".join(before))
            + f'<w:r><w:rPr><w:rFonts w:ascii="{lucida}" w:hAnsi="{lucida}"/><w:sz w:val="19"/>'
            f"</w:rPr>{text(piece)}</w:r>" + run(" ".join(after)), jc="both"))
        cases.append((f"{SPACE_FONTS[0]} 9.5 pt, {what} inside a justified footnote of 10 pt",
                      para(run("The text that holds the reference")
                           + note_reference(len(notes)), **kept)))
    return cases, notes


def line_space_fonts(mode: int = 15) -> Doc:
    suffix = "" if mode == 15 else f"-{mode}"
    times = dict.fromkeys(("ascii", "hAnsi", "eastAsia", "cs"), "Times New Roman")
    cases, notes = space_font_cases()
    return Doc(
        f"E-line-space-fonts{suffix}",
        "Whether white space in a font with higher lines raises its line of Times New Roman 12 "
        "pt: one and three spaces, a no-break space, an en space and a tab inside a line, a "
        "space at its start, at its end and where it wraps, a line and a paragraph of spaces "
        "alone, spaces before the paragraph mark, the line break, the paragraph mark and an "
        "empty paragraph's, in Lucida Sans Unicode and Noto Sans, each beside a letter in the "
        "font, in lines of 1.5 and in a footnote too; white space of 24 pt in the text's own "
        "font; and a space of 9.5 pt in a justified footnote of 10 pt; in compatibility mode "
        f"{mode}",
        "".join(labelled_case(n, label) + content + para(run(f"After case {n:02d}."))
                for n, (label, content) in enumerate(cases, 1))
        + para(run("End of the document.")),
        mode=mode,
        footnotes=tuple(notes),
        run_default_fonts=" ".join(f'w:{slot}="{font}"' for slot, font in times.items()),
        run_default_size=12,
    )


def documents() -> list[Doc]:
    return [
        line_fonts(),
        line_exact(),
        line_at_least(),
        line_multiple(),
        advance_rounding(12),
        advance_rounding(14),
        advance_rounding(15),
        space_before_top(),
        autospacing(False),
        autospacing(True),
        table_indent(14),
        table_indent(15),
        list_shared_abstract(),
        tab_hanging(False),
        tab_hanging(True),
        style_toggles(False),
        style_toggles(True),
        defaults_empty(),
        theme_colors(),
        theme_fonts(),
        tab_hanging(False, 14),
        tab_hanging(True, 14),
        line_fonts_truetype(),
        small_caps(12),
        small_caps(14),
        small_caps(15),
        italic_missing(),
        list_level_inherit(),
        paragraph_units(),
        default_paragraph_style(),
        list_label_format(),
        list_label_rstyle(),
        open_type("E-opentype-on", 15, 1),
        open_type("E-opentype-off", 15, 0),
        open_type("E-opentype-none", 15, None),
        open_type("E-opentype-12", 12, None),
        default_paragraph_style_after_normal(),
        table_style_look(),
        table_style_bands(),
        table_style_bands_5(),
        *(
            table_style_size(size, setting, mode)
            for size in (11, 12, 13)
            for setting, mode in ((1, 15), (None, 15), (None, 14))
        ),
        table_style_not_allowed(),
        table_style_toggles(),
        table_style_toggles_defaults(),
        table_style_header_rows(1),
        table_style_header_rows(0),
        spacing_condensed(),
        tab_margin(),
        highlight(),
        underline(),
        underline_trail_space(),
        strike(),
        tab_leader(),
        bar_tab(),
        auto_color(),
        superscript(),
        section_odd(),
        section_odd_first(),
        section_continuous_headers(),
        section_next_column(),
        keeplines_long(),
        keepnext_chain(),
        page_break_before_top(),
        para_shading(),
        header_tall(),
        header_space_after(),
        header_negative_margin(),
        section_restart_parity(),
        section_continuous_title(),
        keepnext_break(),
        header_no_room(),
        header_taller_than_page(),
        header_space_before(),
        footer_tall_bottom(),
        para_shading_borders(),
        number_formats(),
        bold_missing(),
        soft_hyphen_font(),
        underline_24(),
        superscript_sizes(),
        auto_color_threshold(),
        highlight_tall(),
        underline_trailspace_margin(),
        tab_margin_alone(15),
        tab_margin_alone(14),
        tab_margin_alone(12),
        list_label_height(),
        table_style_size_defaults(15),
        table_style_size_defaults(14),
        table_style_size_defaults(14, "right"),
        table_style_rows_cols(),
        table_style_header_rows_3(1),
        table_style_header_rows_3(0),
        table_style_header_rows_3(None, 14),
        table_style_header_rows_format(),
        table_style_two_defaults(),
        table_cell_margins(),
        table_cell_margins_nil(),
        table_float_align(),
        bold_italic_missing(),
        list_level_linked_no_level(),
        list_level_linked_defaults(),
        table_autofit(),
        table_autofit_14(None),
        table_autofit_14("doNotAutofitConstrainedTables"),
        table_autofit_14("growAutofit"),
        *rows_across_pages(),
        exact_height_overflow(),
        vml_pictures(),
        symbol_font(),
        table_split_borders(),
        table_autofit_shares(),
        table_autofit_beside(15),
        table_autofit_beside(14),
        table_autofit_beside(14, "doNotAutofitConstrainedTables"),
        table_autofit_grow_15(),
        *header_repeat_limits(),
        exact_height_valign(),
        nested_empty_paragraph_14(),
        header_cut(),
        para_shading_borders_sides(),
        number_formats_letters(),
        superscript_steps(),
        table_float_center_margins(),
        table_style_size_pair(13, 12),
        table_style_size_pair(10, 11),
        underline_trailspace_indent(),
        textbox_insets(),
        textbox_anchor(),
        textbox_spacing(),
        textbox_autofit(),
        textbox_fill_outline(),
        textbox_lists(),
        textbox_footer_page(),
        textbox_inline_floating(),
        textbox_from_paragraph(),
        textbox_vml(),
        textbox_bar_tab(),
        shape_colors(),
        paragraph_units_sizes(),
        paragraph_units_line_grid(),
        paragraph_units_char_grid(),
        hidden_pictures(),
        exact_height_cut(),
        row_break_fields(),
        row_break_hidden(),
        row_break_revisions(),
        row_break_numbers(),
        dmap_font(),
        footnote_separator(),
        footnote_two_notes(),
        footnote_no_room(),
        long_note("E-footnote-long", False),
        long_note("E-footnote-long-notice", True),
        footnote_beneath(),
        footnote_beneath_settings(),
        footnote_numbering(),
        footnote_numbering_settings(),
        footnote_table(),
        endnote_doc_end(),
        endnote_doc_end_full(),
        endnote_section_end("E-endnote-section-end", True),
        endnote_section_end("E-endnote-section-end-section", False),
        footnote_header(),
        footnote_hidden(),
        footnote_start_continuous(),
        wrap_square_doc(),
        wrap_tight_doc(),
        wrap_top_bottom_doc(),
        wrap_textbox_doc(),
        wrap_vml_doc(),
        wrap_vml_textbox_doc(),
        cell_mark_height(15),
        cell_mark_height(14),
        textbox_vml_inline(),
        table_style_override_off(11, 15),
        table_style_override_off(12, 15),
        table_style_override_off(11, 14),
        table_cell_margins_style(),
        barcode_pictures(),
        barcode_fields(),
        cut_lines_text(),
        cut_lines_shapes(),
        barcode_font(),
        header_cut_threshold(12),
        header_cut_threshold(24),
        header_cut_distance(),
        header_cut_page_sizes(),
        header_cut_line_heights(),
        header_cut_table(),
        header_cut_first_line(),
        header_cut_margins(),
        table_row_exact_margins(),
        sym_plain_font(),
        greek_caps(),
        cell_mark_height_picture(),
        cell_mark_height_merged(),
        footnote_no_room(14),
        footnote_space_after(),
        footnote_no_room_after_note(),
        footnote_longer_than_page(),
        footnote_widow_room(),
        footnote_cut_lines(15),
        footnote_cut_lines(14),
        footnote_rest_beside_text(),
        link_boxes(),
        subscript_drop(),
        keepnext_last_lines(),
        keepnext_last_lines_section(),
        *(line_multiple_foot(mode) for mode in (15, 14, 12, 11)),
        table_header_repeat_off(),
        justify_nbsp(14),
        justify_nbsp(15),
        endnote_numbering_settings(),
        table_vmerge_heights(15),
        table_vmerge_heights(14),
        justify_narrow(15),
        justify_narrow(14),
        justify_narrow(12),
        justify_narrow(11),
        footnote_pages_section(),
        number_formats_limits(),
        number_formats_languages(),
        number_formats_labels(),
        highlight_spacing(),
        header_cut_first_picture(),
        anchor_page(),
        anchor_margin(),
        anchor_column_character(),
        anchor_paragraph_line(),
        anchor_inside_outside(False),
        anchor_inside_outside(True),
        anchor_stack(),
        anchor_in_cell(),
        anchor_effects(),
        anchor_header(),
        anchor_paragraph_spacing(),
        anchor_paragraph_header_note(),
        vml_anchor_relative(),
        vml_anchor_align(),
        vml_stack(),
        vml_crop_rotate(),
        vml_px_effects(),
        textbox_vml_inline_shapes(),
        hidden_drawings(),
        list_header(),
        list_own_level(),
        list_long_template(300),
        list_long_template(600),
        list_template_controls(),
        list_template_deeper(),
        paragraph_units_normal(),
        paragraph_units_grids(),
        list_label_mark_style(),
        list_label_mark_highlight(),
        table_style_based_on_normal_14(),
        table_style_no_defaults(),
        table_style_normal_both(),
        char_scale_zero(),
        value_line_negative(),
        value_ilvl_high(),
        value_hanging_negative(),
        value_spacing_minus_one(),
        value_theme_tint_short(),
        style_id_case(),
        style_id_repeated(),
        style_id_missing(),
        style_type_unknown(),
        color_hash(),
        whitespace_compat(),
        tab_leader_no_underscore(),
        *(theme_font_lang(*language) for language in THEME_LANGUAGES),
        subscript_drop_derived(),
        embedded_font(),
        textbox_vml_inline_second_line(),
        textbox_vml_inline_page_top(),
        textbox_vml_inline_contexts(),
        wrap_past_page(),
        wrap_parts(),
        wrap_parts_tab(15),
        wrap_parts_tab(12),
        solidus_break(15),
        solidus_break(14),
        *(space_before_top(mode) for mode in (14, 12, 11)),
        rule_hmerge(),
        object_line_height(15, False),
        object_line_height(15, True),
        object_line_height(14, False),
        object_line_height(14, True),
        break_clear(),
        *(break_clear_objects(mode) for mode in (15, 14)),
        table_vmerge_exact_margins(),
        columns_notes(),
        columns_keep(15),
        columns_keep(14),
        columns_objects(),
        tables_joined_formats(),
        tables_joined_bands(),
        table_float_text(15),
        table_float_text(14),
        table_float_pages(15),
        table_float_pages(14),
        table_float_many(),
        *(endnote_pages(mode) for mode in (15, 14)),
        endnote_pages_end("E-endnote-pages-end", 53, True),
        endnote_pages_end("E-endnote-pages-end-off", 53, False),
        endnote_pages_end("E-endnote-pages-notice", 53, True, True),
        endnote_pages_end("E-endnote-pages-room-end", 57, True),
        *(endnote_beside(mode) for mode in (15, 14)),
        endnote_section_columns(),
        table_vmerge_rows(),
        *(lowered_foot(mode) for mode in (15, 12)),
        *(raised_below_picture(mode) for mode in (15, 12)),
        tab_line_height(),
        header_cut_room(),
        number_formats_roman(),
        *(columns_fill(mode) for mode in (15, 14)),
        *(columns_fill_no_balance(mode) for mode in (15, 14)),
        *(columns_start(mode) for mode in (15, 14)),
        columns_break(),
        columns_shape(),
        columns_shape_fewer(),
        columns_shape_more(),
        *(line_multiple_foot(mode, beneath=True) for mode in (15, 14)),
        ptab_doc(),
        shading_joined(),
        table_border_strokes(),
        form_fields(),
        *(space_before_unequal(mode) for mode in (15, 14, 12, 11)),
        autospacing_first(15),
        autospacing_first(14),
        tab_decimal_cell(),
        *(tab_decimal_place(mode) for mode in (15, 14, 12, 11)),
        *(list_break_first(mode) for mode in (15, 14, 12)),
        *(cell_widow(mode) for mode in (15, 14, 12, 11)),
        *(cell_keep_next(mode) for mode in (15, 14)),
        rule_attributes(),
        line_multiple_picture(15),
        line_multiple_picture(14),
        line_gap_object(),
        rule_cell_width(),
        header_cut_room_2(),
        header_cut_footer(True),
        header_cut_footer(False),
        *(east_asian_spacing(defaults, theme, font) for defaults in ("zh-CN", "en-US")
          for theme in ("zh-CN", "en-US") for font in ("SimSun", "Calibri")),
        east_asian_spacing("zh-CN", "zh-CN", "SimSun", compress=False),
        east_asian_latin_space(),
        justify_soft_hyphen(),
        east_asian_hanging(),
        east_asian_hanging(compress=False),
        number_formats_chinese(),
        number_formats_chinese_large(),
        hangul_break(),
        lowered_foot_measure(),
        anchor_character_letter(),
        anchor_paragraph_align(),
        anchor_stack_equal(),
        anchor_inside_strip(False),
        anchor_inside_strip(True),
        picture_turned(15),
        picture_turned(14),
        picture_turned_angles(),
        missing_fonts(),
        *(missing_fonts_by_theme(which, mode) for which in MISSING_THEMES for mode in (15, 14)),
        label_picture_line(15),
        label_picture_line(14),
        line_multiple_picture(12),
        line_multiple_picture(11),
        line_multiple_picture(14, no_leading=True),
        line_multiple_mixed(15),
        line_multiple_mixed(14),
        underline_sizes(),
        symbol_run_long(),
        hint_east_asian_font(),
        footnote_rest_header_rows(15),
        footnote_rest_header_rows(14),
        footnote_whole_then_line(15),
        footnote_whole_then_line(14),
        *(line_east_asian_fonts(mode) for mode in (15, 14, 12, 11)),
        picture_crop_metafile(),
        *(cell_spacing(mode) for mode in (15, 14)),
        cell_spacing_borders(),
        cell_spacing_rows(),
        cell_spacing_values(),
        cell_spacing_pages(),
        row_exceptions(),
        row_alignment(),
        table_style_row_props(),
        hmerge_content(),
        hmerge_no_start(),
        textbox_overflow(),
        textbox_overflow_heights(),
        textbox_overflow_vml(),
        vml_picture_text(),
        textbox_autofit_floating(),
        page_field_continued(15),
        page_field_continued(14),
        table_header_repeat_after(15),
        table_header_repeat_after(14),
        note_number_start(),
        picture_turned_metafile(),
        table_border_strokes_gaps(),
        para_border_strokes(),
        shading_patterns(),
        para_border_bar(),
        para_border_bar_mirror(),
        table_vmerge_pages(),
        table_vmerge_pages(14),
        footnote_rest_width(),
        footnote_rest_width(14),
        table_nested_pages(),
        anchor_cells(),
        table_float_cut(),
        table_float_cut(14),
        rule_cell_modes(12),
        rule_cell_modes(14),
        picture_turned(12),
        picture_turned_aligned(),
        picture_turned_tight(),
        line_space_fonts(),
        line_space_fonts(14),
        line_space_fonts(12),
        textbox_no_room(),
        textbox_joined(),
        textbox_unwrapped(),
        para_border_double(),
        vml_picture_turned(),
        vml_picture_turned(12),
        cell_spacing_own_borders(),
        cell_spacing_joined(),
        cell_spacing_cut(),
        columns_uneven(),
        columns_uneven(14),
        tab_past_object(12),
        tab_past_object(14),
        tab_past_object(),
        style_list_properties(),
    ]


# Columns, floating tables, joined tables and line breaks that clear (#785). Every document
# is set in Liberation Sans, its lines exactly 20 pt high, without space before or after and
# without widow control unless a case names it, and numbers its lines, so that the column,
# page and place of each can be read from the text. A4 with 1 inch margins leaves 697.9 pt
# of body, 34 such lines.


def exact_20_doc(name: str, purpose: str, body: str, **options) -> Doc:
    fonts = " ".join(f'w:{slot}="Liberation Sans"'
                     for slot in ("ascii", "hAnsi", "eastAsia", "cs"))
    return Doc(
        name, purpose, body, run_default_fonts=fonts,
        normal_props=ppr(widow_control=False,
                         space=spacing(before=0, after=0, line=("exact", 20))),
        **options,
    )


def plain_lines(case: int, first: int, last: int, word: str = "line",
               refs: dict[int, str] | None = None) -> str:
    """One-line paragraphs Cnn <word> first ... last; refs end their lines with a note
    reference."""
    refs = refs or {}
    return "".join(
        para(run(f"C{case:02d} {word} {k:02d}" + (" holds a note" if k in refs else ""))
             + refs.get(k, ""))
        for k in range(first, last + 1))


def block_lines(prefix: str, count: int, **props) -> str:
    """One paragraph of count lines <prefix> line 1 ..., parted by line breaks."""
    return para(lines([f"{prefix} line {k}" for k in range(1, count + 1)]), **props)


# Two columns of 207.65 pt and three of 126.4 pt, each with 36 pt between.
TWO_COLUMNS = '<w:cols w:num="2" w:space="720"/>'
THREE_COLUMNS = '<w:cols w:num="3" w:space="720"/>'


def ending_section(content: str, properties: str) -> str:
    """content with properties, a w:sectPr, in its last paragraph, after that paragraph's
    other properties."""
    start = content.rindex("<w:p>") + len("<w:p>")
    head, last = content[:start], content[start:]
    if last.startswith("<w:pPr>"):
        return head + last.replace("</w:pPr>", properties + "</w:pPr>", 1)
    return f"{head}<w:pPr>{properties}</w:pPr>{last}"


def column_cases(cases: list[tuple[str, str, str, str]]) -> tuple[str, tuple, str]:
    """A section of columns for each (label, w:cols, content, content of a continuous
    one-column section after it or ""). Each case's label is the header of its section,
    which the continuous section takes over, so that the columns start at the top of the
    page. Returns the body, the header parts and the last section's properties."""
    sections, headers = [], []
    for n, (label, cols, content, after) in enumerate(cases, 1):
        name = f"header{n}.xml"
        headers.append(header_part(name, para(run(f"Case {n:02d}: {label}"))))
        sections.append((content, section(refs=(("headerReference", "default", name),),
                                          cols=cols)))
        if after:
            sections.append((after, section(kind="continuous")))
    body = "".join(ending_section(content, properties)
                   for content, properties in sections[:-1])
    content, last = sections[-1]
    return body + content, tuple(headers), last


def columns_notes() -> Doc:
    def ref(note_id: int) -> str:
        return note_reference(note_id)

    cases = [
        ("two columns; a 3-line note from line 05 and a 5-line note from line 45",
         TWO_COLUMNS, plain_lines(1, 1, 50, refs={5: ref(1), 45: ref(2)}), ""),
        ("two columns; a 40-line note from line 28, 137.9 pt above the foot of the body",
         TWO_COLUMNS, plain_lines(2, 1, 70, refs={28: ref(3)}), ""),
        ("13 lines in two columns, notes of 2 and 4 lines, then a continuous break",
         TWO_COLUMNS, plain_lines(3, 1, 13, refs={3: ref(4), 10: ref(5)}),
         plain_lines(3, 1, 5, word="after")),
        ("three columns, 126.4 pt wide; a note of 2 lines from line 40",
         THREE_COLUMNS, plain_lines(4, 1, 50, refs={40: ref(6)}), ""),
    ]
    body, headers, last = column_cases(cases)
    exact = spacing(line=("exact", 12))
    notes = tuple(note(note_lines(f"Note {n}", count), space=exact)
                  for n, count in enumerate((3, 5, 40, 2, 4, 2), 1))
    return exact_20_doc(
        "E-columns-notes",
        "Footnotes in columns: one referenced in each of two columns, a 40-line one "
        "referenced low in the first column, two in columns balanced by a continuous break, "
        "and one in three columns narrower than the usual separator: where each note stands, "
        "how wide the separator is, how the notes are numbered and where a long one goes on",
        body, headers=headers, last_section=last, footnotes=notes,
    )


def columns_keep(mode: int = 15) -> Doc:
    before = spacing(before=12, after=0, line=("exact", 20))
    cases = [
        ("32 lines, paragraph A of 2 lines with keepNext, paragraph B of 2 lines",
         plain_lines(1, 1, 32) + block_lines("C01 A", 2, keep_next=True)
         + block_lines("C01 B", 2) + plain_lines(1, 1, 5, word="after")),
        ("32 lines, then a paragraph of 4 lines with keepLines",
         plain_lines(2, 1, 32) + block_lines("C02 P", 4, keep_lines=True)
         + plain_lines(2, 1, 5, word="after")),
        ("33 lines, then a paragraph of 4 lines with widow control",
         plain_lines(3, 1, 33) + block_lines("C03 P", 4, widow_control=True)
         + plain_lines(3, 1, 5, word="after")),
        ("31 lines, then a paragraph of 4 lines with widow control",
         plain_lines(4, 1, 31) + block_lines("C04 P", 4, widow_control=True)
         + plain_lines(4, 1, 5, word="after")),
        ("34 lines, then a line with 12 pt before, first in column 2",
         plain_lines(5, 1, 34) + para(run("C05 spaced line"), space=before)
         + plain_lines(5, 1, 5, word="after")),
        ("68 lines, then a line with 12 pt before, first on page 2 (to compare)",
         plain_lines(6, 1, 68) + para(run("C06 spaced line"), space=before)
         + plain_lines(6, 1, 5, word="after")),
    ]
    body, headers, last = column_cases(
        [(label, TWO_COLUMNS, content, "") for label, content in cases])
    suffix = "" if mode == 15 else f"-{mode}"
    return exact_20_doc(
        f"E-columns-keep{suffix}",
        "Keep rules at the foot of the first of two columns: keepNext, keepLines and widow "
        "control, and a paragraph with 12 pt of space before at the top of the second column "
        f"and at the top of a page; in compatibility mode {mode}",
        body, headers=headers, last_section=last, mode=mode,
    )


def one_column_table(case: int, rows: int) -> str:
    """A table of one column 200 pt wide and fixed, its first row a repeated header row."""
    cells = [([cell(para(run(f"C{case:02d} header row")))], "<w:tblHeader/>")]
    cells += [[cell(para(run(f"C{case:02d} row {k:02d}")))] for k in range(2, rows + 1)]
    return rule_table(cells, [4000], tbl_w=(4000, "dxa"), fixed=True)


def wide_table(case: int, fixed: bool) -> str:
    """A table of 4 rows and two columns of 150 pt: fixed layout with a width of 300 pt, or
    autofit with no table width, its cells asking 150 pt each."""
    half = width(3000, "dxa")
    rows = [[cell(para(run(f"C{case:02d} r{r} left")), half),
             cell(para(run(f"C{case:02d} r{r} right")), half)] for r in range(1, 5)]
    return rule_table(rows, [3000, 3000], tbl_w=(6000, "dxa") if fixed else (0, "auto"),
                      fixed=fixed)


def columns_objects() -> Doc:
    wide = [
        (f"3 lines, {kind} table 300 pt wide, then 40 lines",
         plain_lines(n, 1, 3, word="before") + wide_table(n, fixed)
         + plain_lines(n, 1, 40))
        for n, fixed, kind in ((2, True, "a fixed"), (3, False, "an autofit"))
    ]
    reach = picture_run(anchored_drawing(
        1, 150, 100, drawing_picture("image1.png", 150, 100), across=("column", 120),
        down=("paragraph", 100), wrap=wrap_square(), dist=(0, 0, 9, 9)))
    zero = picture_run(anchored_drawing(
        2, 100, 100, drawing_picture("image1.png", 100, 100), across=("column", 0),
        down=("paragraph", 0), wrap=wrap_square(), dist=(0, 0, 9, 9)))
    cases = [
        ("28 lines, then 12 table rows with a repeated header row",
         plain_lines(1, 1, 28) + one_column_table(1, 12) + plain_lines(1, 1, 3, word="after")),
        *wide,
        ("a square picture 150 pt wide, 120 pt from column 1, 100 pt down",
         para(reach + run(wrap_text(4, 44)))),
        ("a square picture 100 pt wide, 0 pt from its column, at line 39",
         plain_lines(5, 1, 38) + para(zero + run("C05 line 39"))
         + plain_lines(5, 40, 50)),
    ]
    body, headers, last = column_cases(
        [(label, TWO_COLUMNS, content, "") for label, content in cases])
    return exact_20_doc(
        "E-columns-objects",
        "Tables and floating pictures in two columns of 207.65 pt: a table with a repeated "
        "header row going on in the second column, fixed and autofit tables 300 pt wide, a "
        "square-wrapped picture reaching from the first column into the second, and one "
        "placed 0 pt from its column in the second",
        body, headers=headers, last_section=last, media=(WRAP_PICTURE,),
    )


def clear_break(kind: str) -> str:
    return f'<w:r><w:br w:type="textWrapping" w:clear="{kind}"/></w:r>'


def break_clear() -> Doc:
    # #624: two pictures 100 pt wide whose bottoms differ, so that clearing the left one, the
    # right one and both give other places for line 3. But for the first picture's top, which
    # is the top of line 1, no edge of a picture lies on the edge of a line, wherever line 3
    # starts, so that a line beside a picture and one that only touches it cannot be taken for
    # each other.
    def picture(n: int, side: str, top: float, height: float) -> str:
        across = ("margin", 0.0) if side == "left" else ("margin", "right")
        return picture_run(anchored_drawing(
            n, 100, height, drawing_picture("image1.png", 100, height), across=across,
            down=("paragraph", top), wrap=wrap_square(), dist=(0, 0, 9, 9)))

    # (first side, top and height of the second picture, where that stands, the break's kind)
    cases = [
        ("left", 30, 105, "", "left"),
        ("left", 30, 105, "", "right"),
        ("left", 30, 105, "", "all"),
        ("left", 30, 105, "", "none"),
        ("right", 30, 105, "", "left"),
        ("right", 30, 105, "", "right"),
        ("left", 70, 105, ", under line 3", "all"),
        ("left", 125, 60, ", under the first", "all"),
        ("left", 50, 105, ", beside line 3 only", "right"),
    ]
    body = ""
    for n, (side, top, height, place, kind) in enumerate(cases, 1):
        other = "right" if side == "left" else "left"
        label = f"{side} picture at 0 pt, {other} one at {top} pt{place}; clear {kind}"
        anchors = picture(2 * n - 1, side, 0, 90) + picture(2 * n, other, top, height)
        first = f"C{n:02d} line 1"
        rest = [f"C{n:02d} line {k}" for k in range(3, 10)]
        body += (para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1)
                 + para(anchors + run(first) + line_break_run() + run(f"C{n:02d} line 2")
                        + clear_break(kind) + lines(rest)))
    return exact_20_doc(
        "E-break-clear",
        "Line breaks that clear (w:br w:clear left, right, all and none) after the second "
        "line of a paragraph between square-wrapped pictures at the left and right margins "
        "whose bottoms differ, both beside the line of the break, and when the second "
        "picture starts beside the next line only, below it, or below the first picture: "
        "where the next line starts",
        body + para(run("End of the document.")),
        media=(WRAP_PICTURE,),
    )


# Horizontal rules that are not standard ones or ask no share of the width (#803): in Word's
# reference of E-rule-cell-width every rule has o:hrstd "t" and none o:hrpct 0, and Word ignores
# the width in the style. That width, 60 pt, is no share of the text's or the cell's.
RULE_ATTRIBUTES = [
    # (o:hrstd, o:hrpct, the width in the style, o:hralign), None for an attribute left out
    (std, share, points, "center") for std in ("t", None, "f") for share in (None, 0, 500)
    for points in (0, 60)
] + [(std, share, 60, align) for std in ("t", None) for share in (0, 500)
     for align in ("left", "right", None)]


def written_rule(shape: int, std: str | None, share: int | None, points: int,
                 align: str | None) -> str:
    """A run with a rule of these attributes, as RULE_ATTRIBUTES gives them."""
    attrs = "".join(f' o:{name}="{value}"' for name, value in (
        ("hrpct", share), ("hralign", align), ("hrstd", std)) if value is not None)
    style = f"width:{points}pt;height:1.5pt" if points else "width:0;height:1.5pt"
    return (f'<w:r><w:pict><v:rect id="_x0000_i{shape}" style="{style}"{attrs} o:hr="t" '
            'fillcolor="#a0a0a0" stroked="f"/></w:pict></w:r>')


def rule_attributes() -> Doc:
    def rule(n: int, place: str, *attributes) -> str:
        return para(written_rule(1000 + 2 * n + (place == "cell"), *attributes))

    body = ""
    for n, (std, share, points, align) in enumerate(RULE_ATTRIBUTES, 1):
        said = ", ".join(f"{name} {'not written' if value is None else value}" for name, value in (
            ("o:hrstd", std), ("o:hrpct", share), ("width", f"{points} pt"), ("o:hralign", align)))
        body += labelled_case(n, said)
        body += rule(n, "body", std, share, points, align)
        body += rule_table([[cell(rule(n, "cell", std, share, points, align),
                                  width(4000, "dxa"))]], [4000], tbl_w=(4000, "dxa"), fixed=True)
        body += para(space=spacing(line=("exact", 6)))
    return Doc(
        "E-rule-attributes",
        "The width and place of a horizontal rule (VML o:hr) that is a standard one (o:hrstd), "
        "not one or does not say, with o:hrpct not written, 0 and 500, without a width and with "
        "one of 60 pt, and aligned left, centre and right, in the body and in a cell of 200 pt",
        body + para(run("End of the document.")),
    )


# What E-break-clear leaves out (#624): the distance below an object, tight and
# through wrapping, objects of the paragraph before, a table cell, and older modes. The first
# picture is 90 pt high; with its distance of 14 pt below it, or with the lower half of its
# polygon cut away, line 2 starts elsewhere if the break looks at more than the frame. Two cases
# fit on a page wherever the breaks put their lines.
UPPER_HALF = ((0, 0), (0, 10800), (21600, 10800), (21600, 0), (0, 0))


def break_clear_objects(mode: int = 15) -> Doc:
    def picture(n: int, side: str, height: float, wrap: str,
                dist: tuple[float, float, float, float] = (0, 0, 9, 9)) -> str:
        across = ("column", 0.0) if side == "left" else ("column", "right")
        return picture_run(anchored_drawing(
            n, 100, height, drawing_picture("image1.png", 100, height), across=across,
            down=("paragraph", 0), wrap=wrap, dist=dist))

    # No distance above: it would move the label of the case.
    square, far = wrap_square(), (0, 14, 9, 9)
    # (what the label says, the picture's wrapping and distances, the break's kind)
    objects = [
        ("square, distB 14 pt", square, far),
        ("tight, its polygon the whole picture", wrap_tight(WHOLE, False), (0, 0, 9, 9)),
        ("tight, its polygon the upper half", wrap_tight(UPPER_HALF, True), (0, 0, 9, 9)),
        ("through, its polygon the upper half",
         wrap_tight(UPPER_HALF, True, element="wrapThrough"), (0, 0, 9, 9)),
        ("top and bottom, distB 14 pt", TOP_AND_BOTTOM, far),
    ]
    # No line stands beside a picture wrapped top and bottom, so its break has nothing to clear.
    control = " (a control: line 1 is below it)"
    body = ""
    n = 0

    def label(what: str) -> str:
        nonlocal n
        n += 1
        return para(run(f"Case {n:02d}: {what}"), page_break_before=n > 1 and n % 2 == 1)

    def broken(*kinds: str) -> str:
        return (run(f"C{n:02d} line 1") + "".join(map(clear_break, kinds))
                + lines([f"C{n:02d} line {k}" for k in range(2, 9)]))

    for what, wrap, dist in objects:
        body += label(f"left picture, {what}; clear all"
                      + control * (wrap == TOP_AND_BOTTOM))
        body += para(picture(n, "left", 90, wrap, dist) + broken("all"))
    body += label("left picture of the paragraph before, square; clear left")
    body += para(picture(n, "left", 90, square) + run(f"C{n:02d} the anchor paragraph"))
    body += para(broken("left"))
    body += label("no object on the line's height; clear all")
    body += para(broken("all"))
    body += label("two breaks in a row beside a left picture; clear left, then all")
    body += para(picture(n, "left", 90, square) + broken("left", "all"))
    body += label("in a table cell, a square picture in the cell; clear all")
    body += rule_table([[cell(para(picture(n, "left", 90, square) + broken("all"))),
                         cell(para(run("beside")))]], [6000, 3000], tbl_w=(9000, "dxa"),
                       fixed=True) + para()
    suffix = "" if mode == 15 else f"-{mode}"
    return exact_20_doc(
        f"E-break-clear-objects{suffix}",
        "Line breaks that clear (w:br w:clear) beside a picture with a distance below it, "
        "with tight and through wrapping by the whole frame and by its upper half, with top and "
        "bottom wrapping as a control, beside a picture of the paragraph before, with none, "
        "twice in a row and in a table cell: where the next line starts; in compatibility mode "
        f"{mode}",
        body + para(run("End of the document.")),
        media=(WRAP_PICTURE,),
        mode=mode,
    )


def vmerge_margin_table(case: int, count: int, height: float, size: float | None,
                        table_bottom: int = 0, restart: int = 0, continued: int = 0,
                        others: int = 0) -> str:
    """Rows 2 and 3 exactly 30 pt, their first cells merged and holding count lines of exact
    height pt; bottom margins in points of the table, of the merge's first and continuing
    cell and of the other cells of row 3."""
    def mar(points: int) -> str:
        return (f"<w:tcMar>{cell_margin('bottom', twips(points), 'dxa')}</w:tcMar>"
                if points else "")

    exact = '<w:trHeight w:val="600" w:hRule="exact"/>'
    merged = "".join(
        para(run(f"C{case:02d} m{k:02d}", size=size), space=spacing(line=("exact", height)))
        for k in range(1, count + 1))
    margins = ('<w:left w:w="108" w:type="dxa"/>'
               + (cell_margin("bottom", twips(table_bottom), "dxa") if table_bottom else "")
               + '<w:right w:w="108" w:type="dxa"/>')
    return rule_table(
        [row_cells([f"C{case:02d} row 1", "r1 b", "r1 c"]),
         ([cell(merged, '<w:vMerge w:val="restart"/>' + mar(restart)),
           cell(para(run("r2 b"))), cell(para(run("r2 c")))], exact),
         ([cell(para(), "<w:vMerge/>" + mar(continued)),
           cell(para(run("r3 b")), mar(others)), cell(para(run("r3 c")), mar(others))],
          exact),
         row_cells([f"C{case:02d} row 4", "r4 b", "r4 c"])],
        EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True, cell_margins=margins,
    )


def table_vmerge_exact_margins() -> Doc:
    # #713, #730: Word cuts a merge's text at the bottom of rows of exact height, and a
    # row's text at the top of its bottom margin, 40 pt into a row drawn 50 pt high. With 5
    # lines of 20 pt the two cuts of a 60 pt span lie 8 pt apart in one line; lines of 7 pt
    # tell them apart by whole lines.
    five = (5, 20, None)
    fine = (16, 7, 6)
    cases = [
        ("5 lines of 20 pt; the merge's cells have an 8 pt bottom margin", five,
         {"restart": 8, "continued": 8}),
        ("5 lines of 20 pt; no bottom margin", five, {}),
        ("5 lines of 20 pt; the table's bottom margin is 8 pt", five, {"table_bottom": 8}),
        ("16 lines of 7 pt; the merge's cells have an 8 pt bottom margin", fine,
         {"restart": 8, "continued": 8}),
        ("16 lines of 7 pt; no bottom margin", fine, {}),
        ("16 lines of 7 pt; the merge's cells have a 20 pt bottom margin", fine,
         {"restart": 20, "continued": 20}),
        ("16 lines of 7 pt; the table's bottom margin is 20 pt", fine, {"table_bottom": 20}),
        ("16 lines of 7 pt; only the other cells of row 3 have 20 pt at the bottom", fine,
         {"others": 20}),
        ("16 lines of 7 pt; only the continuing cell has a 20 pt bottom margin", fine,
         {"continued": 20}),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), page_break_before=n in (4, 7))
        + vmerge_margin_table(n, *text_lines, **margins) + para()
        for n, (label, text_lines, margins) in enumerate(cases, 1))
    return exact_20_doc(
        "E-table-vmerge-exact-margins",
        "A cell merged over two rows of exactly 30 pt with more text than they hold and a "
        "bottom margin of 8 or 20 pt, its own, the table's or a neighbour's: whether its "
        "text is cut at the border below it or at the top of that margin, and how tall the "
        "rows are",
        body + para(run("End of the document.")),
    )


# The fills of the two table styles of E-tables-joined-formats, greys at least 8 levels
# apart, so that a raster tells every format of each style from every other.
JOINED_KINDS = ("firstRow", "lastRow", "firstCol", "lastCol", "band1Horz", "band2Horz")
JOINED_FILLS = ("808080", "969696", "ACACAC", "BEBEBE", "D0D0D0", "E8E8E8")
OTHER_FILLS = ("8C8C8C", "A2A2A2", "B4B4B4", "C7C7C7", "DCDCDC", "F4F4F4")


def joined_table(case: int, part: int, style_id: str | None = "Joined", cols: int = 3,
                 on: int = 1, header: int = 0, rows: int = 4) -> str:
    """rows rows and cols columns over 450 pt, named Cnn t<part> r<row>c<column>, with a
    w:tblLook of every condition on or off."""
    cells = [[para(run(f"C{case:02d} t{part} r{r}c{c}")) for c in range(1, cols + 1)]
             for r in range(1, rows + 1)]
    return styled_table(style_id, cells, widths=[9000 // cols] * cols, header_rows=header,
                        look_attributes=look(on, on, on, on, on, on))


def tables_joined_formats() -> Doc:
    cases = [
        ("both tables in style Joined, every condition on",
         joined_table(1, 1) + joined_table(1, 2)),
        ("the second table in style Other",
         joined_table(2, 1) + joined_table(2, 2, "Other")),
        ("the second table's w:tblLook with every condition off",
         joined_table(3, 1) + joined_table(3, 2, on=0)),
        ("the first table's w:tblLook with every condition off",
         joined_table(4, 1, on=0) + joined_table(4, 2)),
        ("27 lines, then both tables with w:tblHeader on their first row",
         plain_lines(5, 1, 27) + joined_table(5, 1, header=1)
         + joined_table(5, 2, header=1)),
        ("the second table without w:tblStyle",
         joined_table(6, 1) + joined_table(6, 2, None)),
        ("the second table with four columns over the same width",
         joined_table(7, 1) + joined_table(7, 2, cols=4)),
        ("one table of 8 rows in style Joined (to compare)", joined_table(8, 1, rows=8)),
        # After five rows a band that starts again in the second table falls on other rows
        # than one that runs on.
        ("the first table with five rows, every condition on",
         joined_table(9, 1, rows=5) + joined_table(9, 2)),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1) + content + para()
        for n, (label, content) in enumerate(cases, 1))
    styles = "".join(
        table_style(style_id, [(kind, "000000", fill) for kind, fill in
                               zip(JOINED_KINDS, fills)], row_band=1)
        for style_id, fills in (("Joined", JOINED_FILLS), ("Other", OTHER_FILLS)))
    return exact_20_doc(
        "E-tables-joined-formats",
        "Two tables with nothing between them in a table style with first and last row and "
        "column and row band fills, the second in another style or none, with another "
        "w:tblLook, header rows or four columns, or under a first table of five rows: "
        "which fill Word gives each cell of the joined table",
        body + para(run("End of the document.")),
        styles=styles,
    )


# Column bands and more than two joined tables (#758), which E-tables-joined-formats leaves
# out. The column bands' fills are their own, 8 levels or more from every other's; where a row
# format and a column band meet, the row's is what a single table shows (case 05).
JOINED_COLUMN_FILLS = (("band1Vert", "000000", "C7C7C7"), ("band2Vert", "000000", "F4F4F4"))


def tables_joined_bands() -> Doc:
    cases = [
        ("three tables of 4 rows in style Joined",
         "".join(joined_table(1, part) for part in (1, 2, 3))),
        ("three tables, the second of one row",
         joined_table(2, 1) + joined_table(2, 2, rows=1) + joined_table(2, 3)),
        ("three tables, the second in style Columns",
         joined_table(3, 1) + joined_table(3, 2, "Columns") + joined_table(3, 3)),
        ("three tables, the last row of the joined table in one of a single row",
         joined_table(4, 1) + joined_table(4, 2) + joined_table(4, 3, rows=1)),
        ("one table of 5 columns in style Columns (to compare)",
         joined_table(5, 1, "Columns", cols=5, rows=3)),
        ("two tables in style Columns, of 5 and of 4 columns",
         joined_table(6, 1, "Columns", cols=5, rows=3)
         + joined_table(6, 2, "Columns", cols=4, rows=3)),
        ("two tables in style Pairs, row bands of two rows, of 4 and 6 rows",
         joined_table(7, 1, "Pairs") + joined_table(7, 2, "Pairs", rows=6)),
        ("two tables in style Pairs, of 5 and 6 rows",
         joined_table(8, 1, "Pairs", rows=5) + joined_table(8, 2, "Pairs", rows=6)),
        ("two tables in style Pairs, the first one's w:tblLook with every condition off",
         joined_table(9, 1, "Pairs", on=0, rows=5) + joined_table(9, 2, "Pairs", rows=6)),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), page_break_before=n in (3, 5, 8)) + content + para()
        for n, (label, content) in enumerate(cases, 1))
    row_formats = [(kind, "000000", fill) for kind, fill in zip(JOINED_KINDS, JOINED_FILLS)]
    styles = (table_style("Joined", row_formats, row_band=1)
              + table_style("Columns", row_formats[:4] + list(JOINED_COLUMN_FILLS), col_band=1)
              + table_style("Pairs", row_formats, row_band=2))
    return exact_20_doc(
        "E-tables-joined-bands",
        "Three tables with nothing between them in a table style with fills for the first and "
        "last row and column and row bands, one of them of a single row or in another style; "
        "two of different columns in a style with column bands; and two in a style whose row "
        "bands hold two rows: which fill Word gives each cell of the joined table",
        body + para(run("End of the document.")),
        styles=styles,
    )


FROM_TEXT = 'w:leftFromText="180" w:rightFromText="180"'


def anchored_table(name: str, position: str, rows: int = 3, wide: int = 4000,
                   overlap: str = "", header: bool = False) -> str:
    """A table of one column wide twips wide, fixed, floated by w:tblpPr of position, its
    rows exactly 20 pt high and reading <name> r01 ...; overlap is w:tblOverlap's value,
    header repeats the first row."""
    tbl_pr = f"<w:tblpPr {position}/>"
    if overlap:
        tbl_pr += f'<w:tblOverlap w:val="{overlap}"/>'
    tbl_pr += (f'<w:tblW w:w="{wide}" w:type="dxa"/><w:tblBorders>'
               + "".join(border(s) for s in
                         ("top", "left", "bottom", "right", "insideH", "insideV"))
               + '</w:tblBorders><w:tblLayout w:type="fixed"/>')
    trs = ""
    for k in range(1, rows + 1):
        mark = "<w:tblHeader/>" if header and k == 1 else ""
        trs += (f'<w:tr><w:trPr><w:trHeight w:val="400" w:hRule="exact"/>{mark}</w:trPr>'
                f'<w:tc><w:tcPr><w:tcW w:w="{wide}" w:type="dxa"/></w:tcPr>'
                f"{para(run(f'{name} r{k:02d}'))}</w:tc></w:tr>")
    return (f"<w:tbl><w:tblPr>{tbl_pr}</w:tblPr><w:tblGrid>"
            f'<w:gridCol w:w="{wide}"/></w:tblGrid>{trs}</w:tbl>')


def beside_text(case: int) -> str:
    """Five sentences, about three lines of the text's width, before a floating table."""
    return " ".join(f"Before {k:02d} of case {case:02d} stands above the table."
                    for k in range(1, 6))


def table_float_text(mode: int = 15) -> Doc:
    text = FROM_TEXT + ' w:vertAnchor="text"'
    plain = text + ' w:tblpX="1" w:tblpY="1"'
    cases = [
        ("w:tblpX 1, w:tblpY 1, measured from the text", {"position": plain}),
        ("w:tblpX 1, w:tblpY 475", {"position": text + ' w:tblpX="1" w:tblpY="475"'}),
        ("as case 01, 12 pt before the paragraph after the table",
         {"position": plain, "before": 12}),
        ("w:horzAnchor margin, w:tblpXSpec center, w:tblpY 1",
         {"position": text + ' w:horzAnchor="margin" w:tblpXSpec="center" w:tblpY="1"'}),
        ("as case 01, the table as wide as the text, 451.3 pt",
         {"position": plain, "wide": TEXT_W}),
        ("as case 05, with w:topFromText and w:bottomFromText 200",
         {"position": plain + ' w:topFromText="200" w:bottomFromText="200"',
          "wide": TEXT_W}),
        ("w:tblpX 1, w:tblpY -400", {"position": text + ' w:tblpX="1" w:tblpY="-400"'}),
        ("as case 01, then an empty paragraph and a heading with keepNext",
         {"position": plain, "heading": True}),
    ]
    body = ""
    for n, (label, options) in enumerate(cases, 1):
        heading = ""
        if options.get("heading"):
            heading = para() + para(run(f"C{n:02d} heading kept with the next"),
                                    keep_next=True)
        space = None
        if "before" in options:
            space = spacing(before=options["before"], after=0, line=("exact", 20))
        body += (para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1)
                 + para(run(beside_text(n)))
                 + anchored_table(f"C{n:02d}", options["position"],
                                  wide=options.get("wide", 4000))
                 + heading + para(run(wrap_text(n)), space=space))
    suffix = "" if mode == 15 else f"-{mode}"
    return exact_20_doc(
        f"E-table-float-text{suffix}",
        "Floating tables measured from the text (w:vertAnchor text), each between a "
        "paragraph of three lines and one of about twelve: where the table and each line "
        "stand with small, large and negative w:tblpY, space before, a centred table, a "
        "table as wide as the text and a heading after it; in compatibility mode "
        f"{mode}",
        body + para(run("End of the document.")),
        mode=mode,
    )


def table_float_pages(mode: int = 15) -> Doc:
    text = FROM_TEXT + ' w:vertAnchor="text" w:tblpX="1" w:tblpY="1"'
    page = FROM_TEXT + ' w:vertAnchor="page" w:horzAnchor="margin" w:tblpY="{}"'
    cases = [
        ("24 lines, then 20 rows of 20 pt measured from the text", 24,
         {"position": text, "rows": 20}),
        ("as case 01, with a repeated header row", 24,
         {"position": text, "rows": 20, "header": True}),
        ("3 lines, then 60 rows of 20 pt measured from the text", 3,
         {"position": text, "rows": 60}),
        ("3 rows 800 pt from the top of the page, past the page's edge", 3,
         {"position": page.format(16000)}),
        ("3 rows 740 pt from the top of the page, past the bottom margin", 3,
         {"position": page.format(14800)}),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1)
        + plain_lines(n, 1, filler_lines)
        + anchored_table(f"C{n:02d}", **options)
        + para(run(f"C{n:02d} anchor paragraph")) + plain_lines(n, 1, 5, word="after")
        for n, (label, filler_lines, options) in enumerate(cases, 1))
    suffix = "" if mode == 15 else f"-{mode}"
    return exact_20_doc(
        f"E-table-float-pages{suffix}",
        "Floating tables that do not fit on their page: 20 rows starting 198 pt above the "
        "foot of the body, without and with a header row, 60 rows, and 3 rows measured "
        "from the page that reach past its edge or past the bottom margin; in "
        f"compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
    )


def table_float_many() -> Doc:
    # 150 pt from the top of the page, at the left margin.
    place = (FROM_TEXT + ' w:vertAnchor="page" w:horzAnchor="margin" w:tblpX="1"'
             ' w:tblpY="3000"')

    def pair(case: int, overlap: str, parted: bool) -> str:
        return (anchored_table(f"C{case:02d} A", place, overlap=overlap)
                + (para() if parted else "")
                + anchored_table(f"C{case:02d} B", place, overlap=overlap))

    def picture(n: int) -> str:
        return picture_run(anchored_drawing(
            n, 100, 100, drawing_picture("image1.png", 100, 100), across=("margin", 0),
            down=("page", 150), wrap=wrap_square(), dist=(0, 0, 9, 9)))

    inner = anchored_table(
        "C06 inner", FROM_TEXT + ' w:vertAnchor="text" w:tblpXSpec="right" w:tblpY="1"',
        wide=2000)
    content = (para(run("C06 cell before the inner table")) + inner
               + para(run(wrap_text(6, 8))))
    outer = rule_table([[cell(content, width(6000, "dxa"))]], [6000],
                       tbl_w=(6000, "dxa"), fixed=True)
    cases = [
        ("tables A and B at one place, w:tblOverlap never, a paragraph between",
         pair(1, "never", True) + para(run(wrap_text(1)))),
        ("as case 01, without w:tblOverlap", pair(2, "", True) + para(run(wrap_text(2)))),
        ("as case 02, without the paragraph between the tables",
         pair(3, "", False) + para(run(wrap_text(3)))),
        ("a square picture and a table at one place, without w:tblOverlap",
         anchored_table("C04", place)
         + para(picture(1) + run(wrap_text(4)))),
        ("as case 04, with w:tblOverlap never",
         anchored_table("C05", place, overlap="never")
         + para(picture(2) + run(wrap_text(5)))),
        ("a table floating at the right of a cell 300 pt wide of another table",
         outer + para(run("C06 after the outer table"))),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1) + content_
        for n, (label, content_) in enumerate(cases, 1))
    return exact_20_doc(
        "E-table-float-many",
        "More than one floating object: two floating tables at one place with and without "
        "w:tblOverlap never, parted by a paragraph or not, a floating table and a "
        "square-wrapped picture at one place, and a table floating in a cell of another",
        body + para(run("End of the document.")),
        media=(WRAP_PICTURE,),
    )


# Tables with space between their cells, rows with table properties of their own and the content
# of cells that continue a horizontal merge. The tables have three columns of 100 pt, a fixed
# layout and lines of 0.5 pt, unless a case names something else, in lines of exactly 20 pt.
HUNDRED_GRID = [2000, 2000, 2000]
# The order of CT_TblPr's children (ECMA-376 Part 1, §17.4.60), which w:tblPrEx and the w:tblPr
# of a table style's conditional format keep as well.
TABLE_PROPS = ("tblStyle", "tblpPr", "tblOverlap", "tblStyleRowBandSize", "tblStyleColBandSize",
               "tblW", "jc", "tblCellSpacing", "tblInd", "tblBorders", "shd", "tblLayout",
               "tblCellMar", "tblLook")
BLUE, RED = "0000FF", "FF0000"
FIXED = '<w:tblLayout w:type="fixed"/>'


def table_props(*elements: str) -> str:
    """The table properties elements, each written whole, in the order of the schema; refuses
    one that TABLE_PROPS does not have and one that comes twice."""
    names = [re.match(r"<w:(\w+)", element)[1] for element in elements]
    if len(set(names)) != len(names) or not set(names) <= set(TABLE_PROPS):
        raise ValueError(f"not table properties, or one of them twice: {names}")
    return "".join(e for _, e in sorted(zip(map(TABLE_PROPS.index, names), elements)))


def measure(element: str, value: int, kind: str = "dxa") -> str:
    """A w:tblW, w:tblInd or w:tblCellSpacing of value in the units kind (ST_TblWidth)."""
    return f'<w:{element} w:w="{value}" w:type="{kind}"/>'


def cell_space(value: int = 100, kind: str = "dxa") -> str:
    return measure("tblCellSpacing", value, kind)


def aligned(value: str) -> str:
    return f'<w:jc w:val="{value}"/>'


def filled(fill: str) -> str:
    return f'<w:shd w:val="clear" w:color="auto" w:fill="{fill}"/>'


def side_lines(element: str, sides: str, color: str = "000000", eighths: int = 4,
               style_name: str = "single") -> str:
    """The borders sides (names parted by spaces, in the order of the schema) of a
    w:tblBorders or w:tcBorders."""
    return f"<w:{element}>" + borders_of(sides, color, eighths, style_name) + f"</w:{element}>"


def borders_of(sides: str, color: str = "000000", eighths: int = 4,
               style_name: str = "single") -> str:
    return "".join(f'<w:{side} w:val="{style_name}" w:sz="{eighths}" w:space="0" '
                   f'w:color="{color}"/>' for side in sides.split())


FOUR_SIDES, INSIDE = "top left bottom right", "insideH insideV"
SIX_LINES = side_lines("tblBorders", f"{FOUR_SIDES} {INSIDE}")


def margins_of(element: str = "tblCellMar", **sides: int) -> str:
    """A w:tblCellMar or w:tcMar of the sides given, in twips, in the order of the schema."""
    return f"<w:{element}>" + "".join(
        f'<w:{side} w:w="{sides[side]}" w:type="dxa"/>'
        for side in ("top", "left", "bottom", "right") if side in sides) + f"</w:{element}>"


@dataclass(frozen=True)
class Row:
    """A row of propertied_table(): its cells' contents, or (content, what w:tcPr holds after
    w:tcW), and its w:trPr and w:tblPrEx."""

    cells: tuple[str | tuple[str, str], ...]
    props: str = ""
    exceptions: str = ""


def propertied_table(props: str, rows: list[Row], grid: list[int] | None = None,
                     cell_width: str = "") -> str:
    """A table of these w:tblPr children and rows over grid (three columns of 100 pt unless
    given). Each cell is as wide as the columns it spans, or cell_width, a w:tcW."""
    grid = grid or HUNDRED_GRID
    trs = ""
    for row in rows:
        at, tcs = 0, ""
        for content in row.cells:
            content, tc_pr = content if isinstance(content, tuple) else (content, "")
            span = int((re.search(r'<w:gridSpan w:val="(\d+)"/>', tc_pr) or (0, 1))[1])
            own = cell_width or width(sum(grid[at:at + span]), "dxa")
            at += span
            tcs += f"<w:tc><w:tcPr>{own}{tc_pr}</w:tcPr>{content}</w:tc>"
        if at != len(grid):
            raise ValueError(f"a row of {at} columns over a grid of {len(grid)}")
        trs += ("<w:tr>" + (f"<w:tblPrEx>{row.exceptions}</w:tblPrEx>" if row.exceptions else "")
                + (f"<w:trPr>{row.props}</w:trPr>" if row.props else "") + tcs + "</w:tr>")
    columns_ = "".join(f'<w:gridCol w:w="{w}"/>' for w in grid)
    return (f"<w:tbl><w:tblPr>{props}</w:tblPr><w:tblGrid>{columns_}</w:tblGrid>{trs}</w:tbl>")


def case_cell(case: int, row: int, column: int) -> str:
    """A cell's paragraph, which names its case, row and column."""
    return para(run(f"C{case:02d} r{row}c{column}"))


def case_rows(case: int, tc_pr: str = "", **middle: str) -> list[Row]:
    """Three rows of three cells of w:tcPr tc_pr, the second one with the Row fields middle."""
    return [Row(tuple((case_cell(case, r, c), tc_pr) for c in range(1, 4)),
                **(middle if r == 2 else {})) for r in range(1, 4)]


def labelled_tables(cases: list[tuple[str, Callable[[int], str]]], per_page: int) -> str:
    """Each case's label, the table its number gives and a line right below the table, whose
    place shows where the table ends; per_page cases to a page."""
    return "".join(
        para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1 and n % per_page == 1)
        + make(n) + para(run(f"C{n:02d} the line below the table")) + spacer(12)
        for n, (label, make) in enumerate(cases, 1)) + para(run("End of the document."))


def wide_cells(*others: str) -> Callable[[int], str]:
    """A table at 100 % of the text's width with an autofit layout, as Word writes one: its
    cells a third of it each."""
    third = [3009, 3009, 3008]
    return lambda n: propertied_table(
        table_props(measure("tblW", 5000, "pct"), SIX_LINES, *others), case_rows(n), third,
        width(1667, "pct"))


def cell_spacing(mode: int = 15) -> Doc:
    def fixed(*others: str, wide: str = measure("tblW", 6000)) -> Callable[[int], str]:
        return lambda n: propertied_table(table_props(wide, SIX_LINES, FIXED, *others),
                                          case_rows(n))

    space = "w:tblCellSpacing 100 twips"
    cases = [
        ("no w:tblCellSpacing (to compare)", fixed()),
        ("w:tblCellSpacing 20 twips", fixed(cell_space(20))),
        (space, fixed(cell_space())),
        (f"{space}, w:jc center", fixed(cell_space(), aligned("center"))),
        (f"{space}, w:jc right", fixed(cell_space(), aligned("right"))),
        (f"{space}, w:tblInd 720 twips", fixed(cell_space(), measure("tblInd", 720))),
        (f"{space}, w:tblW 5000 pct, the cells as before",
         fixed(cell_space(), wide=measure("tblW", 5000, "pct"))),
        (f"{space}, w:tblW 5000 pct, autofit, w:tcW 1667 pct", wide_cells(cell_space())),
        ("no w:tblCellSpacing, else as case 08 (to compare)", wide_cells()),
    ]
    suffix = "" if mode == 15 else f"-{mode}"
    return exact_20_doc(
        f"E-cell-spacing{suffix}",
        "Space between the cells of a table (w:tblCellSpacing of 20 and 100 twips): where the "
        "edges of the table and of its cells stand and how high the rows are; at the left, "
        "centred, at the right, with an indent, and in a table at 100 % of the text's width; "
        f"three columns of 100 pt; in compatibility mode {mode}",
        labelled_tables(cases, 4), mode=mode,
    )


def cell_spacing_borders() -> Doc:
    def of(*others: str, tc_pr: str = "") -> Callable[[int], str]:
        return lambda n: propertied_table(
            table_props(measure("tblW", 6000), cell_space(), FIXED, *others),
            case_rows(n, tc_pr))

    outer = borders_of(FOUR_SIDES, BLUE)
    inner = borders_of(INSIDE, RED)
    both = f"<w:tblBorders>{outer}{inner}</w:tblBorders>"
    boxed = side_lines("tcBorders", FOUR_SIDES, RED)

    def green_middle(n: int) -> str:
        first, second, third = case_rows(n)
        a, (content, _), c = second.cells
        green = side_lines("tcBorders", FOUR_SIDES, "008000", 12)
        return propertied_table(
            table_props(measure("tblW", 6000), cell_space(), FIXED, both),
            [first, Row((a, (content, green), c)), third])

    def merged(n: int, across: bool) -> str:
        def own(r: int, c: int, tc_pr: str = "") -> tuple[str, str]:
            return case_cell(n, r, c), tc_pr

        two = '<w:gridSpan w:val="2"/>'
        rows = [Row((own(1, 1, two), own(1, 3))), Row((own(2, 1), own(2, 2), own(2, 3))),
                Row((own(3, 1), own(3, 2, two)))]
        if not across:
            rows = [Row((own(1, 1, RESTART), own(1, 2), own(1, 3))),
                    Row(((para(), GO_ON), own(2, 2), own(2, 3, RESTART))),
                    Row((own(3, 1), own(3, 2), (para(), GO_ON)))]
        return propertied_table(
            table_props(measure("tblW", 6000), cell_space(), FIXED, both), rows)

    cases = [
        ("w:tblBorders with the four outer sides blue, insideH and insideV red", of(both)),
        ("w:tblBorders without insideH and insideV",
         of(f"<w:tblBorders>{outer}</w:tblBorders>")),
        ("w:tblBorders with insideH and insideV alone",
         of(f"<w:tblBorders>{inner}</w:tblBorders>")),
        ("no w:tblBorders, every cell w:tcBorders on four sides, red", of(tc_pr=boxed)),
        ("as case 01, the middle cell w:tcBorders of 1.5 pt, green", green_middle),
        ("as case 01, the table filled FFE699, its cells 9DC3E6",
         of(both, filled("FFE699"), tc_pr=filled("9DC3E6"))),
        ("as case 01, the table filled FFE699, its cells not", of(both, filled("FFE699"))),
        ("as case 01, the cells filled 9DC3E6, the table not", of(both, tc_pr=filled("9DC3E6"))),
        ("as case 01, w:gridSpan 2 at the left of row 1, at the right of row 3",
         lambda n: merged(n, True)),
        ("as case 01, w:vMerge of rows 1 and 2 at the left, 2 and 3 at the right",
         lambda n: merged(n, False)),
    ]
    return exact_20_doc(
        "E-cell-spacing-borders",
        "Which borders and fills Word draws where a table has space between its cells "
        "(w:tblCellSpacing 100 twips): the outer borders blue and the inner ones red, either "
        "alone, borders of the cells alone and against the table's; what fills the space where "
        "the table, its cells or both have a fill; and cells merged across and down",
        labelled_tables(cases, 4),
    )


def cell_spacing_rows() -> Doc:
    def of(space: str, every: str = "", middle: str = "") -> Callable[[int], str]:
        props = table_props(measure("tblW", 6000), SIX_LINES, FIXED,
                            *((space,) if space else ()))
        return lambda n: propertied_table(props, [
            dataclasses.replace(row, props=every or (middle if k == 2 else ""))
            for k, row in enumerate(case_rows(n), 1)])

    exact, least = (f'<w:trHeight w:val="{height}" w:hRule="{rule}"/>'
                    for height, rule in ((600, "exact"), (800, "atLeast")))
    cases = [
        ("rows of exactly 30 pt, w:tblCellSpacing 100", of(cell_space(), exact)),
        ("rows of exactly 30 pt, no spacing (to compare)", of("", exact)),
        ("rows of at least 40 pt, w:tblCellSpacing 100", of(cell_space(), least)),
        ("rows of at least 40 pt, no spacing (to compare)", of("", least)),
        ("the table 0, row 2 w:tblCellSpacing 100 in its w:trPr",
         of(cell_space(0), middle=cell_space())),
        ("the table 100, row 2 w:tblCellSpacing 0 in its w:trPr",
         of(cell_space(), middle=cell_space(0))),
        ("no spacing in the table, every row 100 in its w:trPr", of("", cell_space())),
        ("the table and every row 100, as Word writes it", of(cell_space(), cell_space())),
    ]
    return exact_20_doc(
        "E-cell-spacing-rows",
        "How high rows of exactly 30 pt and of at least 40 pt are with space between the cells "
        "(w:tblCellSpacing 100 twips) and without, and where a row's own w:tblCellSpacing "
        "counts: in the middle row alone, 100 against the table's 0 and 0 against 100, and in "
        "every row, without and with the table's",
        labelled_tables(cases, 3),
    )


def cell_spacing_values() -> Doc:
    def of(space: str, table_style_id: str = "") -> Callable[[int], str]:
        own = [f'<w:tblStyle w:val="{table_style_id}"/>'] if table_style_id else []
        own += [space] if space else []
        return lambda n: propertied_table(
            table_props(measure("tblW", 6000), SIX_LINES, FIXED, *own), case_rows(n))

    def fitted(space: str, texts: tuple[str, str, str]) -> Callable[[int], str]:
        props = table_props(measure("tblW", 0, "auto"), SIX_LINES, *((space,) if space else ()))
        return lambda n: propertied_table(props, [
            Row(tuple(para(run(f"C{n:02d} r1c{c} {texts[c - 1]}".rstrip()))
                      for c in range(1, 4)))], EVEN_GRID, width(0, "auto"))

    short = ("", "words", "a few more words")
    long = ("", "words", "a text that is longer than the page is wide, so that its column takes "
            "what the others leave, and its lines show how much that is with and without space")
    cases = [
        ("the table style gives w:tblCellSpacing 100, the table none", of("", "Spaced")),
        ("the table style gives 100, the table 20", of(cell_space(20), "Spaced")),
        ("w:tblCellSpacing 100 of type nil", of(cell_space(100, "nil"))),
        ("w:tblCellSpacing 100 of type auto", of(cell_space(100, "auto"))),
        ("w:tblCellSpacing 100 of type pct", of(cell_space(100, "pct"))),
        ("autofit, short texts, w:tblCellSpacing 100", fitted(cell_space(), short)),
        ("autofit, short texts, no spacing (to compare)", fitted("", short)),
        ("autofit, a long text, w:tblCellSpacing 100", fitted(cell_space(), long)),
        ("autofit, a long text, no spacing (to compare)", fitted("", long)),
    ]
    spaced = (
        '<w:style w:type="table" w:customStyle="1" w:styleId="Spaced"><w:name w:val="Spaced"/>'
        f'<w:basedOn w:val="TableNormal"/><w:tblPr>{cell_space()}</w:tblPr></w:style>')
    return exact_20_doc(
        "E-cell-spacing-values",
        "Which space between cells counts (w:tblCellSpacing): that of the table style, alone "
        "and against the table's own; the types nil, auto and pct; and how wide the columns of "
        "a table with an autofit layout are with 100 twips between the cells and without, for "
        "short texts and for one longer than the page is wide",
        labelled_tables(cases, 3), styles=spaced,
    )


def cell_spacing_pages() -> Doc:
    # 34 lines of 20 pt fit a page. The label and 24 lines leave 197.9 pt, where a row of one
    # line takes 20.5 pt without space between the cells and up to 31 pt with it.
    def rows(n: int, count: int) -> list[Row]:
        return [Row(tuple(para(run(f"C{n:02d} body {r:02d}{c}")) for c in "abc"))
                for r in range(1, count + 1)]

    def repeated(space: tuple[str, ...]) -> Callable[[int], str]:
        def make(n: int) -> str:
            head = Row(tuple(para(run(f"C{n:02d} header {c}")) for c in "abc"),
                       "<w:tblHeader/>")
            return propertied_table(
                table_props(measure("tblW", 6000), SIX_LINES, FIXED, *space),
                [head, *rows(n, 12)])
        return make

    def cut(space: tuple[str, ...]) -> Callable[[int], str]:
        def make(n: int) -> str:
            tall = Row((block_lines(f"C{n:02d} a", 12), para(run(f"C{n:02d} b")),
                        "".join(para(run(f"C{n:02d} c par {k}")) for k in range(1, 9))))
            first, last = rows(n, 2)
            return propertied_table(
                table_props(measure("tblW", 6000), SIX_LINES, FIXED, *space),
                [first, tall, last])
        return make

    spaced = (cell_space(),)
    cases = [
        ("a header row and 12 rows, w:tblCellSpacing 100", repeated(spaced)),
        ("a header row and 12 rows, no spacing (to compare)", repeated(())),
        ("a row of 12 lines that is cut, w:tblCellSpacing 100", cut(spaced)),
        ("a row of 12 lines that is cut, no spacing (to compare)", cut(())),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1) + plain_lines(n, 1, 24)
        + make(n) + para(run(f"C{n:02d} the line below the table"))
        for n, (label, make) in enumerate(cases, 1))
    return exact_20_doc(
        "E-cell-spacing-pages",
        "A table with space between its cells (w:tblCellSpacing 100 twips) that goes on to a "
        "second page, beside the same without: where its last row ends on the first page, "
        "where the repeated header row and the next row stand on the second, and where a row "
        "cut over the pages ends and goes on",
        body + para(run("End of the document.")),
    )


# Space between cells, what #1081 asks: borders of 1.5 pt, blue around the table and red
# inside it, so that a cell's own border can be lighter than they are. The committed pages are
# grey, so the four colours are apart in grey too: about 28, 77, 113 and 52 of 255.
GREEN, PURPLE = "00B050", "800080"


def two_colors(outer: str, inner: str, eighths: int = 12) -> str:
    """A w:tblBorders with the four outer sides in one colour and the inner ones in another."""
    return ("<w:tblBorders>" + borders_of(FOUR_SIDES, outer, eighths)
            + borders_of(INSIDE, inner, eighths) + "</w:tblBorders>")


def cell_spacing_own_borders() -> Doc:
    table_lines = two_colors(BLUE, RED)
    every = {(r, c) for r in (1, 2, 3) for c in (1, 2, 3)}

    def of(own: str, cells: set[tuple[int, int]], borders: str = table_lines,
           space: tuple[str, ...] = (cell_space(),)) -> Callable[[int], str]:
        """The table with the w:tcBorders own in these cells (row, column)."""
        props = table_props(measure("tblW", 6000), borders, FIXED, *space)
        return lambda n: propertied_table(props, [
            Row(tuple((case_cell(n, r, c), own if (r, c) in cells else "") for c in (1, 2, 3)))
            for r in (1, 2, 3)])

    def none(sides: str = FOUR_SIDES, value: str = "nil") -> str:
        return "<w:tcBorders>" + "".join(
            f'<w:{side} w:val="{value}"/>' for side in sides.split()) + "</w:tcBorders>"

    def green(eighths: int = 4, sides: str = FOUR_SIDES) -> str:
        return side_lines("tcBorders", sides, GREEN, eighths)

    def relief(table: str, cell: str, eighths: int, *space: str) -> Callable[[int], str]:
        """Borders in relief, as Word writes those of a table of an HTML page."""
        return of(side_lines("tcBorders", FOUR_SIDES, "auto", eighths, cell), every,
                  side_lines("tblBorders", FOUR_SIDES, "auto", eighths, table), space)

    middle, corner = {(2, 2)}, {(1, 1)}
    cases = [
        ("no cell has w:tcBorders (to compare)", of("", set())),
        ("the middle cell w:tcBorders of 0.5 pt, green", of(green(), middle)),
        ("the middle cell w:tcBorders of 1.5 pt, green", of(green(12), middle)),
        ("the middle cell w:tcBorders of 3 pt, green", of(green(24), middle)),
        ("the middle cell w:tcBorders nil", of(none(), middle)),
        ("the middle cell w:tcBorders none", of(none(value="none"), middle)),
        ("the middle cell w:tcBorders of 0.5 pt, green, top and left alone",
         of(green(sides="top left"), middle)),
        ("the middle cell w:tcBorders nil, top and left alone", of(none("top left"), middle)),
        ("the first cell w:tcBorders of 0.5 pt, green", of(green(), corner)),
        ("the first cell w:tcBorders nil", of(none(), corner)),
        ("every cell w:tcBorders of 0.5 pt, green", of(green(), every)),
        ("every cell w:tcBorders nil", of(none(), every)),
        ("no spacing, the middle cell w:tcBorders of 0.5 pt, green (to compare)",
         of(green(), middle, space=())),
        ("no spacing, the middle cell w:tcBorders nil (to compare)", of(none(), middle, space=())),
        ("the table outset, every cell outset, 0.75 pt",
         relief("outset", "outset", 6, cell_space())),
        ("the table outset, every cell outset, 2.25 pt",
         relief("outset", "outset", 18, cell_space())),
        ("the table outset, every cell inset, 2.25 pt",
         relief("outset", "inset", 18, cell_space())),
        ("the table inset, every cell outset, 2.25 pt",
         relief("inset", "outset", 18, cell_space())),
        ("no spacing, the table outset, every cell outset, 2.25 pt (to compare)",
         relief("outset", "outset", 18)),
    ]
    return exact_20_doc(
        "E-cell-spacing-own-borders",
        "Which border Word draws around a cell that has its own (w:tcBorders) in a table with "
        "space between its cells (w:tblCellSpacing 100 twips) and borders of 1.5 pt, blue "
        "around it and red inside: green ones of 0.5, 1.5 and 3 pt, nil and none, on every side "
        "or two, of the middle cell, the first or every one, beside the same without space; and "
        "how it draws outset and inset borders of the table and its cells",
        labelled_tables(cases, 4),
    )


def cell_spacing_joined() -> Doc:
    def part(n: int, which: int, space: int | None, borders: str, fill: str = "") -> str:
        """Table which of the case: two rows of three cells."""
        props = table_props(measure("tblW", 6000), borders, FIXED,
                            *((cell_space(space),) if space is not None else ()),
                            *((filled(fill),) if fill else ()))
        return propertied_table(props, [
            Row(tuple(para(run(f"C{n:02d} t{which} r{r}c{c}")) for c in (1, 2, 3)))
            for r in (1, 2)])

    one, two = two_colors(BLUE, RED), two_colors(GREEN, PURPLE)
    yellow, light_green = "FFE699", "C6E0B4"

    def both(first: int | None, second: int | None, between: str = "") -> Callable[[int], str]:
        return lambda n: (part(n, 1, first, one, yellow) + between
                          + part(n, 2, second, two, light_green))

    cases = [
        ("both w:tblCellSpacing 100", both(100, 100)),
        ("both w:tblCellSpacing 100, no fills",
         lambda n: part(n, 1, 100, one) + part(n, 2, 100, two)),
        ("both w:tblCellSpacing 100, table 2 with the borders and fill of table 1",
         lambda n: part(n, 1, 100, one, yellow) + part(n, 2, 100, one, yellow)),
        ("table 1 w:tblCellSpacing 100, table 2 none", both(100, None)),
        ("table 1 no w:tblCellSpacing, table 2 100", both(None, 100)),
        ("table 1 w:tblCellSpacing 100, table 2 40", both(100, 40)),
        ("neither w:tblCellSpacing (to compare)", both(None, None)),
        ("both w:tblCellSpacing 100, a line between them (to compare)",
         both(100, 100, para(run("the line between the tables")))),
    ]
    return exact_20_doc(
        "E-cell-spacing-joined",
        "Two tables with nothing between them, which Word joins, with space between their cells "
        "(w:tblCellSpacing 100 twips) in both, in either and of another value in the second, "
        "table 1 with blue borders around it, red ones inside and a yellow fill, table 2 with "
        "green and purple ones and a green fill: whose borders, fill and space Word gives the "
        "rows, and whether an outline goes around each table or both",
        labelled_tables(cases, 3),
    )


def cell_spacing_cut() -> Doc:
    # As in E-cell-spacing-pages the label and 24 lines leave 197.9 pt of the page.
    space, fill = cell_space(), filled("FFE699")

    def rows(n: int, heights: list[int]) -> list[Row]:
        """Rows of heights lines."""
        return [Row((block_lines(f"C{n:02d} r{r}", height), para(run(f"C{n:02d} r{r} b")),
                     para(run(f"C{n:02d} r{r} c"))))
                for r, height in enumerate(heights, 1)]

    def of(heights: list[int], *others: str) -> Callable[[int], str]:
        props = table_props(measure("tblW", 6000), two_colors(BLUE, RED), FIXED, fill, *others)
        return lambda n: propertied_table(props, rows(n, heights))

    def nested(heights: list[int], *others: str) -> Callable[[int], str]:
        """The table in the one cell of a table with black lines, without space or a fill."""
        inner = of(heights, *others)
        return lambda n: propertied_table(
            table_props(measure("tblW", 6800), SIX_LINES, FIXED),
            [Row((para(run(f"C{n:02d} above the nested table")) + inner(n)
                  + para(run(f"C{n:02d} below the nested table")),))], [6800])

    cases = [
        ("the first row of 12 lines, a second of one", of([12, 1], space)),
        ("the last row of 12 lines, a first of one", of([1, 12], space)),
        ("one row of 12 lines", of([12], space)),
        ("12 rows of one line", of([1] * 12, space)),
        ("12 rows of one line, no spacing (to compare)", of([1] * 12)),
        ("a nested table of 12 rows of one line", nested([1] * 12, space)),
        ("a nested table of rows of 1, 12 and 1 lines", nested([1, 12, 1], space)),
        ("a nested table of 12 rows of one line, no spacing (to compare)", nested([1] * 12)),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1) + plain_lines(n, 1, 24)
        + make(n) + para(run(f"C{n:02d} the line below the table"))
        for n, (label, make) in enumerate(cases, 1))
    return exact_20_doc(
        "E-cell-spacing-cut",
        "A table with space between its cells (w:tblCellSpacing 100 twips), blue borders around "
        "it, red ones inside and a fill, that goes on to a second page: whether its outline and "
        "the borders of the cells close where the page ends and open again on the next, and "
        "where the fill ends and starts, for a first, a last and an only row that is cut, for "
        "a break between two rows, and for a table in a cell of another",
        body + para(run("End of the document.")),
    )


# The last questions for the run of Word of 2026-12-29: columns of different widths that Word
# balances (#1090), a tab whose stop lies past the end of its line, beside a picture (#741), and
# styles that name a list (#1091).


def uneven(*widths: int) -> str:
    """Columns of these widths in points, 36 pt apart; with the gaps they fill the 468 pt of a
    Letter page's text."""
    last = len(widths) - 1
    return columns(len(widths), equal_width=False, widths=tuple(
        (twips(w), 720 if k < last else None) for k, w in enumerate(widths)))


def short_words(prefix: str, count: int) -> str:
    """The prefix and count words of 20 pt in Liberation Sans 11 pt, numbered."""
    return " ".join([prefix, *(f"w{k:02d}" for k in range(1, count + 1))])


def columns_uneven(mode: int = 15) -> Doc:
    narrow_first, wide_first = uneven(144, 288), uneven(288, 144)
    # What the paragraphs have, and the words of each: 8 take one line of 288 pt and two of 144,
    # 15 take two and three, 20 take two and four; 5 take one line of 156 pt and two of 120.
    kept, free = {"widow_control": True}, {"widow_control": False}
    asked = [
        ("144 and 288 pt, a paragraph of 2 or 1 lines, widow control", narrow_first, kept, [8]),
        ("288 and 144 pt, a paragraph of 1 or 2 lines, widow control", wide_first, kept, [8]),
        ("144 and 288 pt, a paragraph of 3 or 2 lines, no widow control", narrow_first, free,
         [15]),
        ("144 and 288 pt, 2 paragraphs of 2 or 1 lines, widow control", narrow_first, kept,
         [8, 8]),
        ("144 and 288 pt, a paragraph of 4 or 2 lines, w:keepLines", narrow_first,
         {**free, "keep_lines": True}, [20]),
        ("120, 120 and 156 pt, a paragraph of 2, 2 or 1 lines, widow control",
         uneven(120, 120, 156), kept, [5]),
    ]
    cases = []
    for n, (label, cols, props, counts) in enumerate(asked, 1):
        inside = [(run(short_words(f"c{n:02d} p{k}", count)), {"space": EXACT_20, **props})
                  for k, count in enumerate(counts, 1)]
        sections = [{"paragraphs": [col_line(f"c{n:02d} above, one column")]},
                    in_columns(inside, cols, "continuous"), one_column_after(f"c{n:02d}")]
        cases.append((f"Case {n:02d}: {label}", [{**s, "size": LETTER} for s in sections]))
    return columns_doc(
        f"E-columns-uneven{'' if mode == 15 else f'-{mode}'}",
        "Whether the first of balanced columns of different widths can stay empty: a paragraph "
        "that takes fewer lines in a later, wider column than in the first and may not be cut, "
        "for widow control or w:keepLines, the same with the wider column first, one that may "
        "be cut, and two in a row, in columns of 144 and 288 pt and of 120, 120 and 156 pt, "
        "between continuous breaks and a line across the page; Liberation Sans, exact 20 pt "
        f"lines; each case on its own page, named in its header; compatibility mode {mode}",
        cases, mode)


# The stop of each case of E-tab-past-object, the end indent and the picture's place, in points
# from the left margin of a Letter page (its text is 468 pt wide), None without a picture.
PAST_OBJECT = [
    ("the line ends at 348 pt, the picture from 360 pt, the stop at 380 pt, over it",
     380, 120, 360),
    ("as case 01, the stop at 355 pt, between the line's end and the picture", 355, 120, 360),
    ("as case 01, the stop at 430 pt, past the picture", 430, 120, 360),
    ("the line ends at the margin, 468 pt, the picture from 474 pt, the stop at 490 pt",
     490, 0, 474),
    ("the picture from 204 pt, in the line, the stop at 234 pt, over it", 234, 0, 204),
    ("the picture from 100 pt, in the line, the stop at 200 pt, past it", 200, 0, 100),
    ("as case 01, no picture (to compare)", 380, 120, None),
]


def tab_past_object(mode: int = 15) -> Doc:
    # An empty line keeps each label clear of the picture below it.
    body = ""
    for n, (label, stop, indent, across) in enumerate(PAST_OBJECT, 1):
        picture = part_picture(n, across) if across is not None else ""
        body += (para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1) + para()
                 + para(picture + run(f"c{n:02d} start") + tab_run()
                        + run("AAAA " + part_text(n, 1, 5)),
                        tabs=[("left", twips(stop))],
                        **({"ind": {"right": twips(indent)}} if indent else {}))
                 + para(run(f"C{n:02d} the paragraph after it")))
    return exact_20_doc(
        f"E-tab-past-object{'' if mode == 15 else f'-{mode}'}",
        "Where Word puts the text after a tab whose one stop lies past the end of its line, when "
        "a floating picture stands beside that end: a picture of 60 x 160 pt, wrapped square on "
        "both sides with no distances, with the stop over it, before it and past it, in the "
        "paragraph's end indent and in the page's margin; a picture inside the line with the "
        f"stop over it and past it; and no picture; in compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
        media=(WRAP_PICTURE,),
        last_section=section(size=LETTER),
    )


def based_style(style_id: str, ppr_xml: str, based_on: str) -> str:
    """para_style() of a style based on another than Normal."""
    return para_style(style_id, ppr_xml).replace('<w:basedOn w:val="Normal"/>',
                                                 f'<w:basedOn w:val="{based_on}"/>')


# The label tells the level: "1.", "a." and "i.", each narrower than the hanging indent of 18 pt.
LEVEL_FORMATS = ("decimal", "lowerLetter", "lowerRoman")


def style_list_properties() -> Doc:
    # Level 0 of list 1 starts its text at 36 pt, level 1 at 72 pt and level 2 at 108 pt; list 2
    # has the same levels, each linked to a style.
    def levels(styles: tuple[str | None, ...] = (None,) * 3) -> list[str]:
        return [level(k, fmt, f"%{k + 1}.", left=720 * (k + 1), hanging=360, p_style=name)
                for k, (fmt, name) in enumerate(zip(LEVEL_FORMATS, styles))]

    def one_level(props: str) -> list[str]:
        """Level 0 alone, with these further paragraph properties, as (before w:ind, after)."""
        before, _, after = props.partition("|")
        return [level(0, "decimal", "%1.", left=720, hanging=360)
                .replace("<w:ind ", before + "<w:ind ").replace("</w:pPr>", after + "</w:pPr>")]

    def names(num_id: int | None = None, ilvl: int | None = None) -> str:
        """A w:numPr of either part or both."""
        return ("<w:numPr>" + (f'<w:ilvl w:val="{ilvl}"/>' if ilvl is not None else "")
                + (f'<w:numId w:val="{num_id}"/>' if num_id is not None else "") + "</w:numPr>")

    def stop(position: int) -> str:
        return f'<w:tabs><w:tab w:val="left" w:pos="{position}"/></w:tabs>'

    ten, twenty = '<w:ind w:left="200"/>', '<w:ind w:left="400"/>'
    right = '<w:jc w:val="right"/>'
    numbering = (
        abstract_num(1, "5C3A0E01", levels())
        + abstract_num(2, "5C3A0E02", levels(("Linked1", "Linked2", "Linked3")))
        + abstract_num(3, "5C3A0E03", one_level('|<w:jc w:val="center"/>'))
        + abstract_num(4, "5C3A0E04", one_level(stop(2200) + "|"))
        + "".join(num(k, k) for k in (1, 2, 3, 4)))
    styles = "".join((
        para_style("A", names(1) + ten),
        based_style("Plain", "", "A"),
        based_style("B", names(ilvl=1), "A"),
        based_style("C", twenty, "A"),
        based_style("D", names(ilvl=1) + twenty, "A"),
        based_style("Again", names(1, 1), "A"),
        para_style("Flush", names(1) + '<w:ind w:left="200" w:firstLine="0"/>'),
        based_style("FlushB", names(ilvl=1), "Flush"),
        para_style("Bare", names(1)),
        based_style("BareB", names(ilvl=1), "Bare"),
        para_style("Linked1", names(2)),
        based_style("Linked2", names(ilvl=1) + ten, "Linked1"),
        based_style("Linked3", names(ilvl=2), "Linked2"),
        para_style("Right", names(3) + right),
        para_style("NoJc", names(3)),
        para_style("Stop", names(4) + stop(3400)),
        para_style("NoStop", names(4)),
    ))
    # (what the case is, the paragraph's style, its own w:numPr)
    cases: list[tuple[str, str, str | None]] = [
        ("A names the list and gives w:left 10 pt", "A", None),
        ("a style based on A that gives neither", "Plain", None),
        ("B, based on A, gives w:ilvl 1 alone", "B", None),
        ("A, and w:ilvl 1 alone in the paragraph's own w:numPr", "A", '<w:ilvl w:val="1"/>'),
        ("A, and the same list and level 0 in the paragraph's own w:numPr", "A",
         '<w:ilvl w:val="0"/><w:numId w:val="1"/>'),
        ("C, based on A, gives w:left 20 pt alone", "C", None),
        ("D, based on A, gives w:ilvl 1 and w:left 20 pt", "D", None),
        ("a style based on A that names the list again, with w:ilvl 1", "Again", None),
        ("a style that names the list and gives w:left 10 pt and w:firstLine 0", "Flush", None),
        ("a style based on that of case 09 that gives w:ilvl 1 alone", "FlushB", None),
        ("a style that gives w:ilvl 1, its base the list and no indent (to compare)", "BareB",
         None),
        ("linked to level 1, based on level 0's style, gives w:ilvl 1 and w:left 10 pt",
         "Linked2", None),
        ("linked to level 2, based on the style of case 12, gives w:ilvl 2 alone", "Linked3",
         None),
        ("the level centred, the style names the list and gives w:jc right", "Right", None),
        ("the level centred, the style gives no w:jc (to compare)", "NoJc", None),
        ("the level has a tab stop at 110 pt, the style gives one at 170 pt", "Stop", None),
        ("the level has a tab stop at 110 pt, the style gives none (to compare)", "NoStop",
         None),
    ]

    def sample(n: int, style_id: str, own: str | None) -> str:
        if "tab stop" in cases[n - 1][0]:
            words = run(f"C{n:02d}") + "".join(tab_run() + run(w) for w in ("one", "two", "three"))
        else:
            words = lines([f"C{n:02d} the paragraph", f"C{n:02d} its second line"])
        return para(words, p_style=style_id, num_pr=own)

    return exact_20_doc(
        "E-style-list-properties",
        "Which indents, alignment and tab stops a paragraph has whose style names a list, those "
        "of the style or of the list's level (left 36, 72 and 108 pt, hanging 18): a style that "
        "gives w:left 10 pt with the list, styles based on it that give nothing, another level, "
        "another indent, both, or the list again, and another level or the same list in the "
        "paragraph itself; the same with w:firstLine 0, without an indent, and with styles the "
        "levels are linked to; and a style's w:jc and tab stop against the level's",
        "".join(
            para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1 and n % 9 == 1)
            + sample(n, style_id, own)
            for n, (label, style_id, own) in enumerate(cases, 1))
        + para(run("End of the document.")),
        styles=styles,
        numbering=numbering,
    )


# A row whose table properties differ from the table's (w:tblPrEx), a row aligned by its own
# w:trPr, and the w:tblPr of a table style's first row.
LONG_CELL_WORD = "Hamburgefontsivhamburgefontsiv"


def exception_table(table: tuple[str, ...], exceptions: str = "", row: str = ""
                    ) -> Callable[[int], str]:
    """A fixed table of three rows, 0.5 pt lines and these further properties, the second row
    of w:tblPrEx exceptions and w:trPr row."""
    props = {re.match(r"<w:(\w+)", e)[1]: e
             for e in (measure("tblW", 6000), SIX_LINES, FIXED, *table)}
    middle = {"props": row, "exceptions": exceptions}
    return lambda n: propertied_table(table_props(*props.values()), case_rows(n, **middle))


def row_exceptions() -> Doc:
    red = side_lines("tblBorders", f"{FOUR_SIDES} {INSIDE}", RED, 12)
    nil = "<w:tblBorders>" + "".join(
        f'<w:{side} w:val="nil"/>' for side in f"{FOUR_SIDES} {INSIDE}".split()
    ) + "</w:tblBorders>"

    def long_word(n: int) -> str:
        first, _, last = case_rows(n)
        middle = Row((para(run(LONG_CELL_WORD)), case_cell(n, 2, 2), case_cell(n, 2, 3)),
                     exceptions='<w:tblLayout w:type="autofit"/>')
        return propertied_table(table_props(measure("tblW", 6000), SIX_LINES, FIXED),
                                [first, middle, last])

    def looks(n: int) -> str:
        def look_of(first_column: int) -> str:
            return ('<w:tblLook w:val="0000" w:firstRow="0" w:lastRow="0" '
                    f'w:firstColumn="{first_column}" w:lastColumn="0" w:noHBand="1" '
                    'w:noVBand="1"/>')
        return propertied_table(
            table_props('<w:tblStyle w:val="FirstColumn"/>', measure("tblW", 6000), SIX_LINES,
                        FIXED, look_of(1)), case_rows(n, exceptions=look_of(0)))

    cases = [
        ("row 2 without exceptions (to compare)", exception_table(())),
        ("w:tblBorders, all six 1.5 pt red", exception_table((), red)),
        ("w:tblBorders, all six nil", exception_table((), nil)),
        ("w:tblBorders with insideV alone, 1.5 pt red",
         exception_table((), side_lines("tblBorders", "insideV", RED, 12))),
        ("w:tblCellMar, left and right 360 twips",
         exception_table((), margins_of(left=360, right=360))),
        ("w:tblCellMar, top 200 and bottom 100 twips",
         exception_table((), margins_of(top=200, bottom=100))),
        ("w:jc center", exception_table((), aligned("center"))),
        ("w:jc right", exception_table((), aligned("right"))),
        ("w:tblInd 720 twips", exception_table((), measure("tblInd", 720))),
        ("w:tblW 4000 twips, the cells 2000 each", exception_table((), measure("tblW", 4000))),
        ("w:shd 9DC3E6, the table without a fill", exception_table((), filled("9DC3E6"))),
        ("w:shd 9DC3E6, the table filled FFE699",
         exception_table((filled("FFE699"),), filled("9DC3E6"))),
        ("w:tblLayout autofit, a word wider than its cell", long_word),
        ("w:tblCellSpacing 100 twips", exception_table((), cell_space())),
        ("w:tblLook without the first column that the table's asks for", looks),
    ]
    first_column = (
        '<w:style w:type="table" w:customStyle="1" w:styleId="FirstColumn">'
        '<w:name w:val="FirstColumn"/><w:basedOn w:val="TableNormal"/>'
        f'<w:tblStylePr w:type="firstCol"><w:tcPr>{filled("9DC3E6")}</w:tcPr></w:tblStylePr>'
        "</w:style>")
    return exact_20_doc(
        "E-row-exceptions",
        "What Word does with each table property that a row sets for itself (w:tblPrEx), in the "
        "middle row of three: w:tblBorders, w:tblCellMar, w:jc, w:tblInd, w:tblW, w:shd, "
        "w:tblLayout, w:tblCellSpacing and w:tblLook, one at a time; a fixed table of three "
        "columns of 100 pt with lines of 0.5 pt",
        labelled_tables(cases, 5), styles=first_column,
    )


def row_alignment() -> Doc:
    def every(value: str) -> Callable[[int], str]:
        return lambda n: propertied_table(
            table_props(measure("tblW", 6000), SIX_LINES, FIXED),
            [dataclasses.replace(row, props=aligned(value)) for row in case_rows(n)])

    centre, right, left = aligned("center"), aligned("right"), aligned("left")
    cases = [
        ("row 2 w:jc center in its w:trPr", exception_table((), row=centre)),
        ("row 2 w:jc right in its w:trPr", exception_table((), row=right)),
        ("row 2 w:jc center in w:trPr, right in w:tblPrEx", exception_table((), right, centre)),
        ("row 2 w:jc right in w:trPr, center in w:tblPrEx", exception_table((), centre, right)),
        ("the table w:jc center, row 2 left in its w:trPr", exception_table((centre,), row=left)),
        ("the table w:jc center, row 2 left in its w:tblPrEx", exception_table((centre,), left)),
        ("every row w:jc center in its w:trPr, the table none", every("center")),
        ("w:tblInd 720 twips, row 2 w:jc center in its w:trPr",
         exception_table((measure("tblInd", 720),), row=centre)),
    ]
    return exact_20_doc(
        "E-row-alignment",
        "Where a row stands that has an alignment of its own (w:jc in w:trPr): center and right "
        "in a table at the left, against another w:jc in the row's w:tblPrEx, left in a centred "
        "table, in every row, and beside the table's indent; the middle row of three, 300 pt "
        "wide",
        labelled_tables(cases, 5),
    )


# (the style's name, the properties its first row has).
FIRST_ROW_PROPS = (
    ("RowMargins", "w:tblCellMar, left 360 and top 200 twips", margins_of(top=200, left=360)),
    ("RowBorders", "w:tblBorders, all six 1.5 pt red",
     side_lines("tblBorders", f"{FOUR_SIDES} {INSIDE}", RED, 12)),
    ("RowIndent", "w:tblInd 720 twips", measure("tblInd", 720)),
    ("RowAligned", "w:jc center", aligned("center")),
    ("RowSpaced", "w:tblCellSpacing 100 twips", cell_space()),
)


def table_style_row_props() -> Doc:
    def style_of(name: str, props: str) -> str:
        condition = (f"<w:tblPr>{props}</w:tblPr>" if props else "") + (
            f'<w:tcPr>{filled("9DC3E6")}</w:tcPr>')
        return (f'<w:style w:type="table" w:customStyle="1" w:styleId="{name}">'
                f'<w:name w:val="{name}"/><w:basedOn w:val="TableNormal"/>'
                f"<w:tblPr>{SIX_LINES}</w:tblPr>"
                f'<w:tblStylePr w:type="firstRow">{condition}</w:tblStylePr></w:style>')

    look_ = ('<w:tblLook w:val="0020" w:firstRow="1" w:lastRow="0" w:firstColumn="0" '
             'w:lastColumn="0" w:noHBand="1" w:noVBand="1"/>')

    def of(name: str, *own: str) -> Callable[[int], str]:
        return lambda n: propertied_table(
            table_props(f'<w:tblStyle w:val="{name}"/>', measure("tblW", 6000), FIXED, look_,
                        *own), case_rows(n))

    cases = [("the first row of the style has a fill alone (to compare)", of("RowPlain"))]
    cases += [(f"the first row of the style: {said}", of(name))
              for name, said, _ in FIRST_ROW_PROPS]
    cases += [
        ("as case 02, the table's own w:tblCellMar left 0",
         of("RowMargins", margins_of(left=0))),
        ("as case 03, the table's own w:tblBorders 0.5 pt black", of("RowBorders", SIX_LINES)),
    ]
    return exact_20_doc(
        "E-table-style-row-props",
        "Which table properties Word takes from the first row's format of a table style (the "
        "w:tblPr of a w:tblStylePr): w:tblCellMar, w:tblBorders, w:tblInd, w:jc and "
        "w:tblCellSpacing, one in each style, beside a fill that shows that the format "
        "applies; and the first two against the table's own",
        labelled_tables(cases, 5),
        styles=style_of("RowPlain", "") + "".join(
            style_of(name, props) for name, _, props in FIRST_ROW_PROPS),
    )


# The content of a cell that continues a horizontal merge (#1008).
MERGE_ACROSS, MERGED_ON = '<w:hMerge w:val="restart"/>', "<w:hMerge/>"


def merged_across(case: int, first: list[tuple[str, str]]) -> str:
    """A table whose first row has these cells, its second row a cell in each column."""
    second = Row(tuple(case_cell(case, 2, c) for c in range(1, 4)))
    return propertied_table(table_props(measure("tblW", 6000), SIX_LINES, FIXED),
                            [Row(tuple(first)), second])


def hmerge_content() -> Doc:
    def of(*contents: str) -> Callable[[int], str]:
        """The merge of as many cells as contents, a cell of its own after two."""
        def make(n: int) -> str:
            cells = [(content.replace("Cnn", f"C{n:02d}"), MERGED_ON if k else MERGE_ACROSS)
                     for k, content in enumerate(contents)]
            return merged_across(n, cells + [(case_cell(n, 1, c), "")
                                             for c in range(len(cells) + 1, 4)])
        return make

    def said(value: str, **props) -> str:
        return para(run(f"Cnn {value}"), **props)

    item = {"list_item": (1, 0)}

    def listed(n: int) -> str:
        return (para(run(f"C{n:02d} item before the table"), **item)
                + of(said("the first cell"), said("item in cell 2", **item))(n)
                + para(run(f"C{n:02d} item after the table"), **item))

    picture = para(picture_run(inline_drawing(1, 72, 36, drawing_picture(
        "image1.png", 72, 36))), space=spacing(line=("auto", 240)))
    nested = propertied_table(
        table_props(measure("tblW", 1760), side_lines("tblBorders", f"{FOUR_SIDES} {INSIDE}", RED),
                    FIXED), [Row((said("a"), said("b")))], [880, 880])
    cases = [
        ("cells 1 and 2 merged, a text in both", of(said("the first cell"), said("cell 2"))),
        ("cells 1 and 2 merged, cell 1 empty, a text in cell 2", of(para(), said("cell 2"))),
        ("cells 1 to 3 merged, a text in cell 2 alone", of(para(), said("cell 2"), para())),
        ("cells 1 to 3 merged, a text in cell 3 alone", of(para(), para(), said("cell 3"))),
        ("cells 1 and 2 merged, a list item in cell 2, more before and after", listed),
        ("cells 1 and 2 merged, a picture of 72 x 36 pt in cell 2",
         of(said("the first cell"), picture)),
        ("cells 1 and 2 merged, a table with red lines in cell 2",
         of(said("the first cell"), nested + said("below it"))),
    ]
    return exact_20_doc(
        "E-hmerge-content",
        "Whether Word shows what a cell holds that continues a horizontal merge (w:hMerge "
        "without a value): a text beside one in the merge's first cell and alone, in the "
        "second and in the third of three cells, a list item, with the list going on after the "
        "table, a picture and a nested table",
        labelled_tables(cases, 5), media=(WRAP_PICTURE,),
        numbering=abstract_num(0, "5C3A0B21", [level(0, "decimal", "%1.", left=360, hanging=360)])
        + num(1, 0),
    )


def hmerge_no_start() -> Doc:
    def of(*kinds: str) -> Callable[[int], str]:
        return lambda n: merged_across(n, [(case_cell(n, 1, c), kind)
                                           for c, kind in enumerate(kinds, 1)])

    cases = [
        ("cell 1 continues a merge, no cell before it", of(MERGED_ON, "", "")),
        ("cell 2 continues a merge, cell 1 has no w:hMerge", of("", MERGED_ON, "")),
        ("cell 1 starts a merge, cell 2 has no w:hMerge, cell 3 continues",
         of(MERGE_ACROSS, "", MERGED_ON)),
    ]
    return exact_20_doc(
        "E-hmerge-no-start",
        "A cell that continues a horizontal merge no cell before it starts (w:hMerge without a "
        "value): the first of a row, one after a cell without w:hMerge, and one parted from the "
        "merge's start by such a cell",
        labelled_tables(cases, 5),
    )


# Text taller than its text box. E-textbox-anchor and
# E-textbox-autofit have such boxes without wps:bodyPr's vertOverflow and with room of one kind.
OVERFLOWS = (None, "overflow", "clip", "ellipsis")


def textbox_overflow() -> Doc:
    n = itertools.count(1)

    def box(content: str, **options) -> str:
        return inline_box(next(n), 216, 48, content, **options)

    six = box_lines("Box line", 6)
    cases = []
    for fit, said in (("<a:noAutofit/>", ""), ("<a:normAutofit/>", ", a:normAutofit")):
        cases += [(f"six lines, {f'vertOverflow {value}' if value else 'no vertOverflow'}{said}",
                   box(six, overflow=value, fit=fit)) for value in OVERFLOWS]
    cases.append(("six lines, a:normAutofit with fontScale 62.5 % and lnSpcReduction 20 %",
                  box(six, fit='<a:normAutofit fontScale="62500" lnSpcReduction="20000"/>')))

    def picture(height: float) -> str:
        return para(picture_run(inline_drawing(next(n) + 100, 72, height, drawing_picture(
            "image1.png", 72, height))))

    boxed = para(lines([f"Filled line {k}" for k in range(1, 5)]), shading=GREY,
                 borders=paragraph_borders(1))
    cases += [
        ("one line, then a picture 60 pt tall that starts in the box",
         box(box_lines("Box line", 1) + picture(60))),
        ("four lines, then a picture 24 pt tall below the box's bottom",
         box(box_lines("Box line", 4) + picture(24))),
        ("one line, then a paragraph of four lines with a fill and borders",
         box(box_lines("Box line", 1) + boxed)),
    ]
    return Doc(
        "E-textbox-overflow",
        "What Word draws of a text taller than its box: six lines in an inline box of "
        "216 x 48 pt without vertOverflow and with overflow, clip and ellipsis, each with "
        "a:noAutofit and with a:normAutofit, once with a font scale; a picture and a paragraph "
        "with a fill and borders that cross the bottom of the box, and a picture below it",
        box_cases(cases, after=66) + para(run("End of the document.")),
        media=(WRAP_PICTURE,),
    )


# In Calibri 11 pt a line is 13.43 pt tall: with a top inset of 3.6 pt, line 3 ends 43.9 pt below
# the top of the box and line 4 57.3 pt.
OVERFLOW_HEIGHTS = (40, 44, 48, 52)
OVERFLOW_BOTTOMS = (3.6, 0, 18)


def textbox_overflow_heights() -> Doc:
    cases = [(f"six lines in a box {height} pt tall, a bottom inset of {bottom:g} pt",
              (height, bottom)) for bottom in OVERFLOW_BOTTOMS for height in OVERFLOW_HEIGHTS]
    return Doc(
        "E-textbox-overflow-heights",
        "Whether Word cuts the line at the bottom of a text box in its middle or leaves it out "
        "whole, and whether the box or its bottom inset bounds the text: six lines of Calibri "
        "11 pt in inline boxes 40, 44, 48 and 52 pt tall with a top inset of 3.6 pt and bottom "
        "insets of 3.6, 0 and 18 pt",
        box_cases([(label, inline_box(k, 216, height, box_lines("Box line", 6),
                                      insets=(7.2, 3.6, 7.2, bottom)))
                   for k, (label, (height, bottom)) in enumerate(cases, 1)], after=48)
        + para(run("End of the document.")),
    )


def textbox_overflow_vml() -> Doc:
    six = box_lines("Box line", 6)
    size = "width:216pt;height:48pt"
    floating = ("position:absolute;margin-left:144pt;margin-top:12pt;" + size
                + ";z-index:{};mso-position-horizontal-relative:margin")
    cases = [
        ("inline, no inset written", vml_box("t1", size, six, first=True)),
        ("inline, an inset of 0", vml_box("t2", size, six, "0,0,0,0")),
        ("inline, v-text-anchor middle", vml_box("t3", size + ";v-text-anchor:middle", six)),
        ("inline, v-text-anchor bottom", vml_box("t4", size + ";v-text-anchor:bottom", six)),
        ("inline, a v:rect with a v:textbox", vml_text_shape("rect", "t5", size, six)),
        ("floating, no inset written",
         vml_box("t6", floating.format(1), six) + run("The anchor of case 06.")),
        ("floating, an inset of 0",
         vml_box("t7", floating.format(2), six, "0,0,0,0") + run("The anchor of case 07.")),
    ]
    return Doc(
        "E-textbox-overflow-vml",
        "What Word draws of six lines of text in a VML text box of 216 x 48 pt (v:textbox) that "
        "is not fitted to its text (no mso-fit-shape-to-text): inline with the default inset "
        "and with none, with v-text-anchor middle and bottom, a v:rect, and floating",
        box_cases(cases, before=48, after=72) + para(run("End of the document.")),
    )


def vml_filled_text(shape_id: str, content: str, inset: str | None, frame: bool) -> str:
    """A run holding a VML picture of 216 x 72 pt with a text of its own: a v:shape of the
    picture type with v:imagedata, or, with frame, a v:rect whose fill is the picture (v:fill
    of type frame); the v:textbox has this inset."""
    insets = f' inset="{inset}"' if inset is not None else ""
    text_ = f"<v:textbox{insets}><w:txbxContent>{content}</w:txbxContent></v:textbox>"
    style_ = 'style="width:216pt;height:72pt"'
    rel = media_id("image1.png")
    if frame:
        shape = (f'<v:rect id="{shape_id}" {style_} strokeweight=".5pt">'
                 f'<v:fill r:id="{rel}" o:title="" recolor="t" type="frame"/>{text_}</v:rect>')
    else:
        shape = (f'<v:shape id="{shape_id}" type="#_x0000_t75" {style_} stroked="t" '
                 f'strokeweight=".5pt"><v:imagedata r:id="{rel}" o:title=""/>{text_}</v:shape>')
    return f"<w:r><w:pict>{'' if frame else PICTURE_FRAME}{shape}</w:pict></w:r>"


def vml_picture_text() -> Doc:
    kinds = (("a v:shape with v:imagedata", False), ("a v:rect with v:fill of type frame", True))
    cases = []
    for said, frame in kinds:
        for inset, name in ((None, "no inset written"), ("0,0,0,0", "an inset of 0")):
            cases.append((f"{said} and v:textbox, {name}", frame, inset, 2))
        cases.append((f"{said} and v:textbox, eight lines of text", frame, None, 8))
    drawn = []
    for n, (label, frame, inset, count) in enumerate(cases, 1):
        shape = vml_filled_text(f"p{n}", box_lines(f"Case {n:02d} text", count), inset, frame)
        if n > 1:  # The type is defined once.
            shape = shape.replace(PICTURE_FRAME, "")
        drawn.append((label, shape))
    return Doc(
        "E-vml-picture-text",
        "Whether Word draws the text of a VML picture and where: an inline v:shape of "
        "216 x 72 pt with a v:imagedata and a v:textbox, and a v:rect filled with the picture "
        "(v:fill of type frame) and a v:textbox, each with the default inset, with none and "
        "with more lines than its height holds",
        box_cases(drawn, after=54) + para(run("End of the document.")),
        media=(("image1.png", grey_png(144, 48, 208)),),
    )


# A floating box that Word fits to its text (a:spAutoFit), written shorter and taller than the
# text needs. The text's lines are 20 pt tall: four take 87.2 pt with the insets, one 27.2 pt.
# An A5 page with sides of 54 pt holds 22 such lines, 311.5 pt wide; each label fits on one.
FITTED_BOXES = (("20 pt tall, 4 lines", 20, 4), ("120 pt tall, 1 line", 120, 1))
FITTED_PLACES = (("36 pt down", 36), ("align bottom", "bottom"), ("align center", "center"))
FITTED_WRAPS = (("square", wrap_square()), ("top and bottom", TOP_AND_BOTTOM))
FITTED_PAGE = {"size": A5, "sides": (1080, 1080)}


def textbox_autofit_floating() -> Doc:
    ids = itertools.count(1)

    def box(prefix: str, height: float, count: int, down: tuple[str, float | str],
            wrap: str) -> str:
        n = next(ids)
        return shape_run(anchored_drawing(
            n, 144, height, wps_shape(144, height, box_lines(f"{prefix} box line", count),
                                      fit="<a:spAutoFit/>"),
            across=("margin", 0), down=down, wrap=wrap))

    body, headers, n = "", [], 0
    in_text = [(wrapped, place, said, height, count) for wrapped in FITTED_WRAPS
               for place in FITTED_PLACES for said, height, count in FITTED_BOXES]
    for (wrapping, wrap), (where, down), said, height, count in in_text:
        n += 1
        # Lines down to the bottom margin, where the box may stand; no more than the page holds
        # beside a box higher up that keeps its lines from the whole width.
        last_line = 21 if wrap != TOP_AND_BOTTOM or down == "bottom" else 14
        body += para(box(f"C{n:02d}", height, count, ("margin", down), wrap)
                     + run(f"Case {n:02d}: {said}, {where}, {wrapping}"),
                     page_break_before=n > 1)
        body += plain_lines(n, 1, last_line)
    body = ending_section(body, section(**FITTED_PAGE))
    in_header = [(wrapped, *box_) for wrapped in FITTED_WRAPS for box_ in FITTED_BOXES]
    for k, ((wrapping, wrap), said, height, count) in enumerate(in_header, 1):
        name, n = f"header{k}.xml", n + 1
        headers.append(header_part(name, para(
            box(f"C{n:02d}", height, count, ("paragraph", 0), wrap)
            + run(f"C{n:02d} header, the anchor"))))
        content = (para(run(f"Case {n:02d}: in the header, {said}, {wrapping}"))
                   + plain_lines(n, 1, 10))
        properties = section(refs=(("headerReference", "default", name),), **FITTED_PAGE)
        body += content if k == len(in_header) else ending_section(content, properties)
    return exact_20_doc(
        "E-textbox-autofit-floating",
        "Where a floating text box stands that Word fits to its text (a:spAutoFit), and what "
        "room the text leaves it, when it is written 20 pt tall for four lines, which need "
        "87.2 pt, and 120 pt tall for one, which needs 27.2 pt: 144 pt wide at the left margin, "
        "36 pt below the top margin, at the bottom margin and in the middle, wrapped square "
        "and top and bottom, on A5 pages; and in a header",
        body, headers=tuple(headers), last_section=properties,
    )


# Text boxes without room for their text, with joined paragraphs, and that do not wrap (#1066).
# In Calibri 11 pt a line is 13.43 pt tall, four take 53.7 pt.
NO_ROOM_SIZE = (216, 72)


def textbox_no_room() -> Doc:
    ids = itertools.count(1)
    four = box_lines("Box line", 4)

    def box(top: float, bottom: float, **options) -> str:
        return inline_box(next(ids), *NO_ROOM_SIZE, four, insets=(7.2, top, 7.2, bottom),
                          **options)

    cases = [
        ("insets of 22 pt above and 22 below leave 28 pt, two lines (to compare)", box(22, 22)),
        ("insets of 30 pt above and 30 below leave 12 pt, less than a line", box(30, 30)),
        ("insets of 36 pt above and 36 below leave nothing", box(36, 36)),
        ("insets of 40 pt above and 60 below, taller than the box", box(40, 60)),
        ("as case 04, vertOverflow clip", box(40, 60, overflow="clip")),
        ("as case 04, anchor ctr", box(40, 60, anchor="ctr")),
        ("as case 04, anchor b", box(40, 60, anchor="b")),
        ("an inset of 84 pt above, more than the box's height, and 0 below", box(84, 0)),
        # As the LibreOffice document tdf137025.docx, which Word 16 saved, has it.
        ("a box of 284 x 198 pt, insets of 85 and 113 pt leave nothing, anchor ctr", inline_box(
            next(ids), 284, 198, four, insets=(28, 85, 57, 113), anchor="ctr",
            overflow="overflow")),
        ("VML, an inset of 7.2pt,40pt,7.2pt,60pt", vml_box(
            "t1", "width:216pt;height:72pt", four, "7.2pt,40pt,7.2pt,60pt", first=True)),
    ]
    return Doc(
        "E-textbox-no-room",
        "Whether Word shows the text of a text box whose top and bottom insets leave it less "
        "than a line, nothing or less than nothing, and where: four lines in inline boxes of "
        "216 x 72 pt with a 0.5 pt outline, anchored at the top, in the middle and at the "
        "bottom, with vertOverflow clip, with a top inset taller than the box, one box as a "
        "document from outside has it, and a VML text box",
        box_cases(cases, before=54, after=78) + para(run("End of the document.")),
    )


def textbox_joined() -> Doc:
    ids, changes = itertools.count(1), itertools.count(1)
    kinds = {
        "": lambda: None,
        "deleted": lambda: f'<w:del w:id="{next(changes)}" {REVISION}/>',
        "hidden": lambda: VANISH,
    }

    def four(kind: str, joined: int) -> str:
        """Four paragraphs of a line, the marks of the first joined of this kind."""
        return "".join(para(run(f"Box line {k}"), mark=kinds[kind if k <= joined else ""]())
                       for k in range(1, 5))

    cases = []
    for said, height, fit in (("written 48 pt tall", 48, "<a:noAutofit/>"),
                              ("fitted (spAutoFit), written 90 pt tall", 90, "<a:spAutoFit/>")):
        cases += [
            (f"{what}, the box {said}", inline_box(next(ids), 216, height, four(kind, joined),
                                                   fit=fit))
            for what, kind, joined in (
                ("four paragraphs (to compare)", "", 0),
                ("the mark of line 1 deleted", "deleted", 1),
                ("the mark of line 1 hidden", "hidden", 1),
                ("the marks of lines 1 and 2 deleted", "deleted", 2),
                ("the marks of lines 1 and 2 hidden", "hidden", 2))]
    return Doc(
        "E-textbox-joined",
        "Whether Word joins the paragraphs of a text box whose marks are deleted as a tracked "
        "change (w:del in the mark's w:rPr) or hidden (w:vanish), and so shows one or two lines "
        "less of the four: in a box written 48 pt tall, which holds three, and in one fitted to "
        "its text (a:spAutoFit), whose height tells their number; inline boxes 216 pt wide with "
        "a 0.5 pt outline",
        box_cases(cases, after=30) + para(run("End of the document.")),
    )


# 187 pt wide in Calibri 11 pt, in boxes 72 pt wide that start 180 pt from the margin: it stays
# on the page whichever side it leaves its box on, and in a box that grows to its width.
UNWRAPPED_TEXT = "A line of text that does not wrap in its box"
UNWRAPPED_INDENT = {"left": 3600}


def textbox_unwrapped() -> Doc:
    ids = itertools.count(1)
    fitted, written = "<a:spAutoFit/>", "<a:noAutofit/>"

    def content(jc: str = "left") -> str:
        return para(run(UNWRAPPED_TEXT), jc=jc)

    def box(content_: str, fit: str, width: float = 72, wrap: str = "none") -> str:
        return inline_box(next(ids), width, 36, content_, fit=fit, wrap=wrap)

    def floating(align: str, width: float = 72) -> str:
        return shape_run(anchored_drawing(
            next(ids), width, 36, wps_shape(width, 36, content(), fit=fitted, wrap="none"),
            across=("margin", align), down=("paragraph", 24)))

    def vml(shape_id: str, textbox_style: str, first: bool = False) -> str:
        return vml_text_shape("shape", shape_id, "width:72pt;height:36pt;mso-wrap-style:none",
                              content(), textbox_style=textbox_style, first=first)

    inline = [("wrap square, spAutoFit (to compare)", box(content(), fitted, wrap="square"))]
    for fit, said in ((fitted, "spAutoFit"), (written, "noAutofit")):
        inline += [(f"wrap none, {said}, the text aligned {jc}", box(content(jc), fit))
                   for jc in ("left", "center", "right")]
    inline += [
        ("wrap none, spAutoFit, the box written 240 pt wide", box(content(), fitted, 240)),
        ("wrap none, spAutoFit, a second line aligned right",
         box(content() + para(run("Short"), jc="right"), fitted)),
        ("VML, mso-wrap-style:none and mso-fit-shape-to-text:t",
         vml("u1", "mso-fit-shape-to-text:t", True)),
        ("VML, mso-wrap-style:none, not fitted", vml("u2", "")),
    ]
    body = "".join(
        labelled_case(n, label, space=spacing(before=12))
        + para(shape, space=spacing(before=6, after=36), ind=UNWRAPPED_INDENT)
        for n, (label, shape) in enumerate(inline, 1))
    n = len(inline)
    for align in ("right", "center"):
        n += 1
        body += (labelled_case(n, f"floating, wrap none, spAutoFit, aligned {align} on the "
                                  "margins", space=spacing(before=12))
                 + para(floating(align) + run(f"The anchor of case {n:02d}."),
                        space=spacing(after=72)))
    n += 1
    # The label of a document's sensitivity as Office puts it into headers, here with an outline
    # and other words; its insets leave 5 pt across.
    sensitivity = shape_run(anchored_drawing(
        next(ids), 35, 48,
        wps_shape(35, 48, para(run("Internal / Interne", size=10)), fit=fitted,
                  wrap="none", insets=(0, 25, 30, 0), overflow="overflow"),
        across=("page", "right"), down=("page", "top"), dist=(0, 0, 0, 0)))
    body += (labelled_case(n, "as a sensitivity label, wrap none, spAutoFit, at the page's top "
                              "right", page_break_before=True)
             + para(sensitivity + run(f"The anchor of case {n:02d}.")))
    return Doc(
        "E-textbox-unwrapped",
        "Where Word starts the text of a text box that does not wrap (wps:bodyPr wrap none) and "
        "is wider than its box, for each alignment, whether it cuts the text off at the sides, "
        "and how wide and tall it draws a box fitted to such text (a:spAutoFit): inline boxes "
        "72 pt wide and one of 240 pt, VML text boxes with mso-wrap-style:none, floating boxes "
        "aligned right and center, and a box like Office's sensitivity labels",
        body + para(run("End of the document.")),
    )


# The PAGE field where a paragraph, a table row or a note goes on to another page. Every case is
# a section numbered from 99, so that its pages are 99, 100 and 101, "ninety-nine", "one hundred"
# and "one hundred one": in Liberation Serif 11 pt 50.1, 54.7 and 73.3 pt wide. Lines of exactly
# 20 pt; the header gives the number of each page.
SERIF_FONTS = LIBERATION_FONTS.replace("Sans", "Serif")
PAGE_START = 99
IN_WORDS = "PAGE \\* CardText"
# "Cnn line kk" and these words take 276.0 pt; the right indent leaves the field 52.4 pt, room
# for "ninety-nine" but not for "one hundred".
AT_THE_EDGE = " ends at the edge with the page's number in words: "
EDGE_INDENT = 2458
# In a note, whose text is 10 pt, they take 250.9 pt; its own indent leaves the field 47.6 pt,
# where "ninety-nine" takes 45.5 pt and "one hundred" 49.7 pt.
NOTE_EDGE_INDENT = 3056
# The width of a cell with as much room for its text, and its margins of 5.4 pt.
WORDS_CELL = 1264
SEPARATOR_SERIF = 12.7


def field_lines(prefix: str, count: int, fields: dict[int, str], lead: str = "") -> str:
    """The runs of count lines <prefix> line 01 ... of one paragraph, parted by line breaks, the
    first after lead; the lines that fields names end with a PAGE field of its instruction."""
    said = {"PAGE": ", page ", IN_WORDS: AT_THE_EDGE}
    return line_break_run().join(
        run((lead if k == 1 else "") + f"{prefix} line {k:02d}" + said.get(fields.get(k, ""), ""))
        + (field(fields[k]) if k in fields else "") for k in range(1, count + 1))


def room_below(label: str, room: float) -> str:
    """The case's label and an empty paragraph that leaves room points of the page."""
    return para(run(label)) + spacer(round(20 * (BODY_HEIGHT - 20 - room)) / 20)


def page_field_continued(mode: int = 15) -> Doc:
    page, words = "PAGE", IN_WORDS
    edge = {"ind": {"right": EDGE_INDENT}}

    def paragraph(n: int, room: int, count: int, fields: dict[int, str], **props) -> str:
        # Room for that many lines, and 10 pt more.
        return room_below(labels[n], 20 * room + 10) + para(
            field_lines(f"C{n:02d}", count, fields), **props)

    def table(n: int, room: float, rows: list, grid: list[int]) -> str:
        return room_below(labels[n], room) + rule_table(rows, grid, tbl_w=(sum(grid), "dxa"),
                                                        fixed=True)

    def split_row(n: int, first: str) -> str:
        texts = [first, para(field_lines(f"C{n:02d} b", 10, {2: page, 10: page}))
                 + para(field_lines(f"C{n:02d} b2", 4, {1: page, 4: page})),
                 para(field_lines(f"C{n:02d} c", 2, {1: page}))]
        return table(n, 212, [[cell(t) for t in texts]], EVEN_GRID)

    def header_table(n: int, headers: list[list[str]], grid: list[int]) -> str:
        # Eight body rows of exactly 21 pt on the first page, under headers of one line each.
        rows = [([cell(content) for content in row], "<w:tblHeader/>") for row in headers]
        rows += [(row_cells([f"C{n:02d} row {k:02d}", f"row {k:02d} b", f"row {k:02d} c"]),
                  '<w:trHeight w:val="420" w:hRule="exact"/>') for k in range(1, 47)]
        return table(n, 20.5 * len(headers) + 21 * 8 + 10, rows, grid)

    def said(value: str, instr: str | None = None) -> str:
        return para(run(value) + (field(instr) if instr else ""))

    def noted(n: int, room: int, reference: str, pages: int = 1) -> str:
        # Room for the separator, that many lines of the note and 10 pt more; a line of text on
        # each later page, so that the note goes on in the pages of its own section.
        return (room_below(labels[n], 20 + SEPARATOR_SERIF + 20 * room + 10)
                + para(run(f"C{n:02d} the line that holds the reference") + reference)
                + "".join(para(run(f"C{n:02d} the text of page {k}"), page_break_before=True)
                          for k in range(2, pages + 1)))

    def note_text(n: int, count: int, fields: dict[int, str], kind: str = "footnote",
                  **props) -> str:
        return note(field_lines(f"C{n:02d}", count, fields, lead=" "), kind=kind,
                    space=EXACT_20, widow_control=False, **props)

    labels = {n: f"Case {n:02d}: {label}" for n, label in enumerate((
        "a paragraph on two pages, PAGE in lines 1, 10, 11 and 16",
        "a paragraph on two pages, PAGE \\* CardText at the right edge of lines 5 and 13",
        "a paragraph on three pages, PAGE in lines 2, 10, 11, 30, 44, 45 and 48",
        "a table row on two pages, PAGE in its three cells",
        "a table row on two pages with a table in it, PAGE in each row of that table",
        "a table on three pages, PAGE, NUMPAGES and SECTIONPAGES in its header row",
        "a table on three pages, PAGE \\* CardText in a narrow cell of its header row",
        "a table on three pages with two header rows, PAGE in the second",
        "a footnote of 70 lines, PAGE in lines 1, 31, 32, 64, 65 and 70",
        "a footnote of 70 lines, PAGE \\* CardText at the right edge of lines 10, 40 and 68",
        "an endnote of 16 lines on two pages, PAGE in lines 1, 8, 9 and 16"), 1)}
    inner = rule_table([[cell(said(f"C05 inner row {k:02d}, page ", page))]
                        for k in range(1, 15)], [3600], tbl_w=(3600, "dxa"), fixed=True)
    narrow = [WORDS_CELL, 3881, 3881]
    contents = [
        paragraph(1, 10, 16, {1: page, 10: page, 11: page, 16: page}),
        paragraph(2, 10, 18, {5: words, 13: words}, **edge),
        paragraph(3, 10, 48, dict.fromkeys((2, 10, 11, 30, 44, 45, 48), page)),
        split_row(4, para(field_lines("C04 a", 16, {3: page, 10: page, 11: page, 14: page}))),
        table(5, 217, [[cell(said("C05 above the inner table") + inner
                             + said("C05 below it, page ", page)),
                        cell(said("C05 b, page ", page))]], HALF_GRID),
        header_table(6, [[said("C06 page ", page), said("C06 pages ", "NUMPAGES"),
                          said("C06 section pages ", "SECTIONPAGES")]], EVEN_GRID),
        header_table(7, [[said("", words), said("C07 header b"), said("C07 header c")]], narrow),
        header_table(8, [[said(f"C08 header 1 {c}") for c in "abc"],
                         [said("C08 header 2, page ", page), said("C08 header 2 b"),
                          said("C08 header 2 c")]], EVEN_GRID),
        noted(9, 31, note_reference(1), pages=3),
        noted(10, 31, note_reference(2), pages=3),
        noted(11, 8, end_ref(1)),
    ]
    own = section(refs=HEADER_REFS[:1], page_start=PAGE_START)
    # A table ends its section in an empty paragraph.
    body = "".join(content + para(sect=own) if content.endswith("</w:tbl>")
                   else ending_section(content, own) for content in contents[:-1])
    suffix = "" if mode == 15 else f"-{mode}"
    doc = exact_20_doc(
        f"E-page-field-continued{suffix}",
        "Which number a PAGE field shows where its paragraph, table row, header row or note goes "
        "on to another page, and whether lines and heights follow it: pages numbered from 99, "
        "so that PAGE \\* CardText is \"ninety-nine\", which fits its line, and then \"one "
        "hundred\", which does not; paragraphs on two and three pages, a row cut between "
        "pages, a table in it, repeated header rows with PAGE, NUMPAGES and SECTIONPAGES, a "
        f"footnote longer than a page and an endnote on two; in compatibility mode {mode}",
        body + contents[-1],
        mode=mode,
        headers=(header_part("header1.xml", para(run("The header, page ") + field(page))),),
        footnotes=(note_text(9, 70, dict.fromkeys((1, 31, 32, 64, 65, 70), page)),
                   note_text(10, 70, dict.fromkeys((10, 40, 68), words),
                             ind={"right": NOTE_EDGE_INDENT})),
        endnotes=(note_text(11, 16, dict.fromkeys((1, 8, 9, 16), page), kind="endnote"),),
        last_section=own,
    )
    return dataclasses.replace(doc, run_default_fonts=SERIF_FONTS)


def table_header_repeat_after(mode: int = 15) -> Doc:
    # E-table-header-repeat-off, case 02: header rows of 22 lines each, then a row of 1 line and
    # one of 10 lines that may not split, which does not fit under the header rows on the next
    # page either. Word leaves them off there and starts the paragraph after the table on a
    # page of its own (#718). Its page 1 has about 57 pt left below the row of 1 line; a row of
    # 3 lines takes 46 pt, so the 2 lines above the table of case 02 send it to the next
    # page, where the header rows leave it room.
    cant_split = "<w:cantSplit/>"
    cases = [
        # (label, lines above, lines of each header row, lines of row 2, its w:trPr, rows after)
        ("row 2 of 10 lines that may not split, then a paragraph", 0, 22, 10, cant_split, 0),
        ("2 lines above; row 2 of 3 lines that may not split", 2, 22, 3, cant_split, 0),
        ("row 2 of 10 lines that may split", 0, 22, 10, "", 0),
        ("row 2 of 10 lines that may not split, then 2 rows", 0, 22, 10, cant_split, 2),
        ("as case 01, an empty paragraph after the table", 0, 22, 10, cant_split, 0),
        ("as case 01, right after it a table of 2 columns, which Word joins to it",
         0, 22, 10, cant_split, 0),
        ("header rows of 15 lines, so that all fits on one page", 0, 15, 10, cant_split, 0),
    ]
    body = ""
    for n, (label, above, head, tall, tr_pr, after) in enumerate(cases, 1):
        rows = [([cell(numbered_lines(f"Case {n:02d} head {r}", head)),
                  cell(para(run(f"Case {n:02d} head {r}b"))),
                  cell(para(run(f"Case {n:02d} head {r}c")))], "<w:tblHeader/>") for r in (1, 2)]
        rows.append(row_cells([f"Case {n:02d} row 1", "row 1 b", "row 1 c"]))
        rows.append(([cell(numbered_lines(f"Case {n:02d} row 2 line", tall)),
                      cell(para(run("row 2 b"))), cell(para(run("row 2 c")))], tr_pr))
        rows += [row_cells([f"Case {n:02d} row {r}", f"row {r} b", f"row {r} c"])
                 for r in range(3, 3 + after)]
        body += (para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1)
                 + numbered_lines(f"Case {n:02d} above", above)
                 + rule_table(rows, EVEN_GRID, tbl_w=(TEXT_W, "dxa"), fixed=True,
                              border_eighths=48))
        if n == 5:
            body += para()
        elif n == 6:
            # Nothing between them makes the tables one (E-tables-joined-formats).
            body += rule_table([row_cells([f"Case 06 joined table, row {r}", f"row {r} b"])
                                for r in range(1, 4)], HALF_GRID, tbl_w=(TEXT_W, "dxa"),
                               fixed=True)
        body += para(run(f"Case {n:02d} the paragraph after the table"))
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-table-header-repeat-after{suffix}",
        "When the paragraph after a table goes to a page of its own because the header rows "
        "(w:tblHeader) are left off the table's last page: two header rows of 22 lines, a row "
        "of 1 line and one of 10 lines that may not split, one of 3 lines, one that may split, "
        "two more rows, an empty paragraph after it, a table of 2 columns joined to it, and "
        f"header rows of 15 lines that leave room for all; in compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
    )


# The numbers of footnotes in sections that do not say where the numbers restart, so that they
# are numbered on from section to section (ECMA-376 Part 1, §17.11.19), one footnote in each. In
# E-footnote-numbering such a section without a w:numStart gives its first note, the sixth of
# the document, the number 6. Whether the notes before are added to a w:numStart as well is the
# question, so the first sections have the w:numStart that gives the number wanted if they are,
# and the last ones have that number itself. The formats and the numbers are those of
# E-number-formats-chinese, whose sections restart the numbers.
def counted_starts() -> list[tuple[str, int, int]]:
    """(format, w:numStart, the number if the notes before are added) of each first section."""
    wanted = [(CHINESE_FORMATS[0], 0)]
    wanted += [(fmt, value) for value in CHINESE_PAGES[1:] for fmt in CHINESE_FORMATS]
    return [(fmt, value - before, value) for before, (fmt, value) in enumerate(wanted)]


# (format, w:numStart, w:numRestart) of the sections after them.
NOTE_STARTS = [
    ("decimal", 5, None), ("decimal", 30, "continuous"), ("decimal", None, None),
    *((fmt, value, None) for fmt in CHINESE_FORMATS for value in CHINESE_PAGES),
]


def note_number_start() -> Doc:
    pages = []
    sections = [(fmt, start, None) for fmt, start, _ in counted_starts()] + NOTE_STARTS
    for n, (fmt, start, restart) in enumerate(sections, 1):
        said = f"w:numStart {start}" if start is not None else "no w:numStart"
        said += f", w:numRestart {restart}" if restart else ""
        pages.append(([[run(f"Case {n:02d}: {fmt}, {said}, notes before: {n - 1}"),
                        run(f"Case {n:02d} reference") + note_reference(n)]],
                      section(size=A5, sides=(720, 720), notes=section_notes(
                          note_props(fmt=fmt, start=start, restart=restart)))))
    return han_document(
        "E-note-number-start",
        "Whether footnotes in a section without w:numRestart, where they are numbered on, start "
        "at its w:numStart or at that and the notes before it, and the text of their numbers in "
        "chineseCounting, chineseCountingThousand and chineseLegalSimplified: sections of one "
        "footnote whose w:numStart gives 0, 10, 11, 20, 105, 110, 1010 and 10000 with the notes "
        "before added; decimal from 5, from 30 with w:numRestart continuous written out and "
        "in a section after it without a w:numStart; and those numbers as w:numStart",
        note_pages(pages),
        footnotes=tuple(note(run(f" Case {n:02d} footnote.")) for n in range(1, len(pages) + 1)),
        last_section=pages[-1][1],
    )


# What the borders, shading patterns and turned metafiles of the first release need to know of
# Word (#1009), in Liberation Sans 11 pt.
# A drawing of 144 x 72 pt, 20 units to the point, that looks different from every side: a frame,
# a filled triangle in the top left corner, a line from there to the opposite corner, and the word
# "Turned" in the top right one.
TURNED_SIZE = (2880, 1440)
TURNED_SHAPES = (
    ("the frame", "line", "404040", ((20, 20), (2860, 20), (2860, 1420), (20, 1420), (20, 20))),
    ("the triangle", "polygon", "E02020", ((60, 60), (760, 60), (60, 620))),
    ("the line", "line", "2040E0", ((420, 380), (2820, 1380))),
)
# The word, its place (left end of the baseline), the size of its font and its advances in
# Liberation Sans (Arial's), in units.
TURNED_WORD = ("Turned", (1200, 500), 480, (293, 267, 160, 267, 267, 267))
TURNED_FACE = "Liberation Sans"


def turned_word_emf() -> tuple[bytes, ...]:
    """The records of TURNED_WORD in an EMF picture after TURNED_SHAPES, black, transparent
    around, the reference point on the baseline."""
    word, (x, y), size, advances = TURNED_WORD
    index = len(TURNED_SHAPES) + 1
    face = TURNED_FACE.encode("utf-16-le").ljust(64, b"\0")
    # LOGFONTW: height, width, escapement, orientation, weight; italic, underline, strike-out,
    # character set, precisions, quality, pitch and family; then the rest of an EXTLOGFONTW.
    font = struct.pack("<5i8B", -size, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0x22) + face
    letters = word.encode("utf-16-le")
    letters += b"\0" * (-len(letters) % 4)
    bounds = struct.pack("<4i", x, y - size, x + sum(advances), y + size // 4)
    # From the pixels of the device, 1440 an inch, to hundredths of a millimetre.
    scale = 2540 / 1440
    text_at = 8 + 16 + 12 + 40
    return (
        emf_record(82, struct.pack("<I", index) + font.ljust(320, b"\0")),
        emf_record(37, struct.pack("<I", index)),  # EMR_SELECTOBJECT
        emf_record(18, struct.pack("<I", 1)),  # EMR_SETBKMODE TRANSPARENT
        emf_record(22, struct.pack("<I", 24)),  # EMR_SETTEXTALIGN TA_BASELINE
        emf_record(24, struct.pack("<I", 0)),  # EMR_SETTEXTCOLOR
        # EMR_EXTTEXTOUTW: bounds, GM_COMPATIBLE and its scales; the reference point, the
        # count, where the letters start, no options, no rectangle, where the advances start.
        emf_record(84, bounds + struct.pack("<Iff", 1, scale, scale)
                   + struct.pack("<2i3I4iI", x, y, len(word), text_at, 0, 0, 0, 0, 0,
                                 text_at + len(letters))
                   + letters + struct.pack(f"<{len(word)}I", *advances)),
    )


def turned_word_wmf() -> tuple[bytes, ...]:
    """The same records in a WMF picture."""
    word, (x, y), size, advances = TURNED_WORD

    def words(data: bytes) -> list[int]:
        return [w for (w,) in struct.iter_unpack("<H", data + b"\0" * (len(data) % 2))]

    font = (struct.pack("<5h8B", -size, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0x22)
            + TURNED_FACE.encode("ascii") + b"\0")
    return (
        wmf_record(0x02FB, *words(font)),  # META_CREATEFONTINDIRECT
        wmf_record(0x012D, len(TURNED_SHAPES) + 1),  # META_SELECTOBJECT
        wmf_record(0x0102, 1),  # META_SETBKMODE TRANSPARENT
        wmf_record(0x012E, 24),  # META_SETTEXTALIGN TA_BASELINE
        wmf_record(0x0209, 0, 0),  # META_SETTEXTCOLOR
        # META_EXTTEXTOUT: y, x, the count, no options; the letters and their advances.
        wmf_record(0x0A32, y, x, len(word), 0, *words(word.encode("ascii")), *advances),
    )


def picture_turned_metafile() -> Doc:
    media = (("image1.emf", shapes_emf(TURNED_SHAPES, TURNED_SIZE, turned_word_emf())),
             ("image2.wmf", shapes_wmf(TURNED_SHAPES, TURNED_SIZE, turned_word_wmf())))
    width, height = (side / 20 for side in TURNED_SIZE)
    in_line = [
        # (label, a:xfrm's attributes, a:srcRect, effect extent, space before and after)
        ("not turned", "", "", (0, 0, 0, 0), 0),
        ("rot 5400000 (90 degrees)", ' rot="5400000"', "", TURNED_EFFECTS, 0),
        ("rot 10800000 (180 degrees)", ' rot="10800000"', "", (0, 0, 0, 0), 0),
        ("rot 16200000 (270 degrees)", ' rot="16200000"', "", TURNED_EFFECTS, 0),
        ("rot 1800000 (30 degrees)", ' rot="1800000"', "", (0, 0, 0, 0), 36),
        ("flipH", ' flipH="1"', "", (0, 0, 0, 0), 0),
        ("flipV", ' flipV="1"', "", (0, 0, 0, 0), 0),
        ("flipH and rot 5400000 (90 degrees)", ' rot="5400000" flipH="1"', "",
         TURNED_EFFECTS, 0),
        ("the right half cropped off, rot 5400000 (90 degrees)", ' rot="5400000"',
         '<a:srcRect r="50000"/>', (0, 0, 0, 0), 0),
    ]
    body, n = "", 0
    for name, _ in media:
        kind, first = name[-3:].upper(), n
        for label, turn, crop, effects, room in in_line:
            n += 1
            wide = width / 2 if crop else width
            body += labelled_case(n, f"{kind}, in line, {label}", space=spacing(before=6),
                                  page_break_before=n > 1 and n - first in (1, 5, 9))
            body += para(picture_run(inline_drawing(
                n, wide, height, drawing_picture(name, wide, height, turn=turn, crop=crop),
                effects=effects)), space=spacing(before=room, after=room))
        n += 1
        body += labelled_case(n, f"{kind}, floating, top and bottom, rot 5400000 (90 degrees)",
                              space=spacing(before=6))
        body += para(picture_run(anchored_drawing(
            n, width, height, drawing_picture(name, width, height, turn=' rot="5400000"'),
            across=("margin", TURNED_ACROSS), down=("paragraph", TURNED_DOWN),
            wrap=TOP_AND_BOTTOM, effects=TURNED_EFFECTS))
            + lines([f"C{n:02d} anchor paragraph, line {k}" for k in (1, 2, 3)]))
        body += para(run(f"C{n:02d} the line below"))
        for label, extra, after in (("rotation:90", ";rotation:90", 168),
                                    ("flip:x", ";flip:x", 120)):
            n += 1
            # Not wrapped: 54 pt down, the turned picture starts 18 pt below the top of the
            # anchor paragraph, and the space after that paragraph keeps the next line clear.
            body += labelled_case(n, f"{kind}, VML, floating, not wrapped, {label}",
                                  space=spacing(before=6), page_break_before=extra != ";flip:x")
            body += para(vml_floating(name, f"t{n}", (width, height), n,
                                      ("margin", TURNED_ACROSS), ("text", 54), extra,
                                      first=n == len(in_line) + 2)
                         + run(f"C{n:02d} the anchor paragraph"), space=spacing(after=after))
            body += para(run(f"C{n:02d} the line below"))
    return Doc(
        "E-picture-turned-metafile",
        "How Word turns and mirrors an EMF and a WMF picture of 144 x 72 pt, and what becomes of "
        "its text: a red triangle in its top left corner, a blue line from there to the opposite "
        "corner, a grey frame and the word \"Turned\" in Liberation Sans 24 pt at the top right; "
        "in line, not turned, turned by 90, 180, 270 and 30 degrees, flipH, flipV, flipH with "
        "90 degrees, and turned by 90 degrees with the right half cropped off; floating, "
        "turned by 90 degrees; and in VML with rotation:90 and with flip:x",
        body + para(run("End of the document.")),
        run_default_fonts=LIBERATION_FONTS,
        media=media,
    )


# The border styles that E-table-border-strokes leaves out, and the widths asked of each.
GAP_STYLES = tuple(f"{strokes}{gap}Gap" for gap in ("Medium", "Large")
                   for strokes in ("thinThick", "thickThin", "thinThickThin"))
RELIEF_STYLES = ("threeDEmboss", "threeDEngrave", "outset", "inset")
STROKE_WIDTHS = (4, 12, 24)
# (style, width, colour): waves, dashDotStroked at the one width Word offers, and the styles
# with a relief, whose two sides are told apart in automatic colour and in a blue.
OTHER_STROKES = (
    *((name, eighths, "000000") for name in ("wave", "doubleWave") for eighths in (6, 12)),
    ("dashDotStroked", 24, "000000"),
    *((name, eighths, color) for name in RELIEF_STYLES
      for eighths, color in ((6, "auto"), (24, "auto"), (24, "548DD4"))),
)


def stroke_label(name: str, eighths: int, color: str) -> str:
    return f"{name}, w:sz {eighths} ({eighths / 8:g} pt), {color}"


def table_border_strokes_gaps() -> Doc:
    cases = [(name, eighths, "000000") for name in GAP_STYLES for eighths in STROKE_WIDTHS]
    cases += [(name, 24, "000000") for name in STROKE_STYLES] + list(OTHER_STROKES)
    tables = [(f"all six table borders {stroke_label(*case)}", stroked_table(*case))
              for case in cases]
    # As the tables that frame the headers of three documents of tests/corpus/business.
    sides = {"top": "thinThickLargeGap", "left": "thinThickLargeGap",
             "bottom": "thickThinLargeGap", "right": "thickThinLargeGap"}
    tables.append(("top, left thinThickLargeGap, bottom, right thickThinLargeGap, 3 pt, 548DD4",
                   stroked_table("", 24, "548DD4", sides)))
    body = ""
    for n, (label, table_xml) in enumerate(tables, 1):
        body += (
            page_para(run(f"Case {n:02d}: {label}"), page_break_before=n % 5 == 1 and n > 1)
            + table_xml
            + page_para(run(f"Between the tables of case {n:02d}; below, single 0.5 pt"))
            + stroked_table("single", 4)
            + page_para(run(f"After case {n:02d}."))
        )
    return Doc(
        "E-table-border-strokes-gaps",
        "Table borders of the styles E-table-border-strokes leaves out, on all six sides of a 2 "
        "by 2 fixed table, each followed by the same table in single 0.5 pt: the styles of "
        "medium and large gaps at 0.5, 1.5 and 3 pt; that document's five styles at 3 pt; wave "
        "and doubleWave at 0.75 and 1.5 pt, dashDotStroked at 3 pt; the four styles with a "
        "relief at 0.75 and 3 pt; and a frame of thinThickLargeGap and thickThinLargeGap in "
        "548DD4: the strokes and gaps Word draws and how far text and rows move",
        body + page_para(run("End of the document.")),
        run_default_fonts=LIBERATION_FONTS,
    )


BOX_SIDES = ("top", "left", "bottom", "right")
# Every style of ST_Border that draws lines but single, thick and double.
PARAGRAPH_STROKES = (
    *((name, eighths, "000000") for name in (
        "dotted", "dashed", "dashSmallGap", "dotDash", "dotDotDash", "triple",
        "thinThickSmallGap", "thickThinSmallGap", "thinThickThinSmallGap", *GAP_STYLES)
      for eighths in STROKE_WIDTHS),
    *OTHER_STROKES,
)


def stroked_box(name: str, eighths: int, color: str = "000000",
                sides: tuple[str, ...] = BOX_SIDES, between: str = "") -> str:
    """A w:pBdr of lines of this style on these sides, 1 pt from the text above and below it, or
    between two paragraphs, and 4 pt beside it; w:between in a colour of its own if one is given."""
    return "<w:pBdr>" + "".join(
        f'<w:{side} w:val="{name}" w:sz="{eighths}" '
        f'w:space="{4 if side in ("left", "right") else 1}" '
        f'w:color="{between if between and side == "between" else color}"/>'
        for side in sides) + "</w:pBdr>"


def para_border_strokes() -> Doc:
    def boxed(n: int, borders: str, label: str, new_page: bool) -> str:
        return (labelled_case(n, label, space=spacing(before=6), page_break_before=new_page)
                + para(run(f"C{n:02d} the paragraph with borders"), borders=borders)
                + para(run(f"C{n:02d} the paragraph after it")))

    # Nine cases to a page, three styles of three widths.
    body = "".join(boxed(n, stroked_box(*case), stroke_label(*case), n > 1 and n % 9 == 1)
                   for n, case in enumerate(PARAGRAPH_STROKES, 1))
    n = len(PARAGRAPH_STROKES) + 1
    between = stroked_box("triple", 12, sides=(*BOX_SIDES, "between"))
    body += (labelled_case(n, "two paragraphs with w:between, triple, 1.5 pt",
                           space=spacing(before=6), page_break_before=True)
             + para(run(f"C{n:02d} the first paragraph"), borders=between)
             + para(run(f"C{n:02d} the second paragraph"), borders=between)
             + para(run(f"C{n:02d} the paragraph after them")))
    notes = {"footnote": [], "endnote": []}
    for kind, entries in notes.items():
        for name in ("single", "thinThickSmallGap"):
            n += 1
            entries.append(
                note(run(f" C{n:02d} the note with borders"), kind=kind,
                     borders=stroked_box(name, 12))
                + para(run(f"C{n:02d} the paragraph after it"),
                       p_style=f"{kind.capitalize()}Text"))
            body += para(run(f"Case {n:02d}: a paragraph of {'an' if kind == 'endnote' else 'a'} "
                             f"{kind}, {name}, 1.5 pt") + note_reference(len(entries), kind),
                         space=spacing(before=6))
    return Doc(
        "E-para-border-strokes",
        "Paragraph borders on all four sides, w:space 1 above and below and 4 beside, in every "
        "style of ST_Border that draws lines but single, thick and double, each on a paragraph "
        "of one line with one without borders after it: the strokes and gaps Word draws and how "
        "far the text below moves; at 0.5, 1.5 and 3 pt, wave and doubleWave at 0.75 and 1.5 "
        "pt, dashDotStroked at 3 pt, the four styles with a relief at 0.75 and 3 pt; triple "
        "with w:between; and single and thinThickSmallGap in footnotes and endnotes",
        body,
        run_default_fonts=LIBERATION_FONTS,
        footnotes=tuple(notes["footnote"]),
        endnotes=tuple(notes["endnote"]),
    )


def para_border_double() -> Doc:
    # A page holds 34 lines. A label and 32 lines leave 37.9 pt, room for a paragraph with the
    # lines above and below it, 32 pt, and not for a second one.
    def pair(n: int, borders: str) -> tuple[str, str]:
        return (para(run(f"C{n:02d} the first paragraph"), borders=borders),
                para(run(f"C{n:02d} the second paragraph"), borders=borders))

    def told_apart(style: str) -> str:
        """The box with w:between in red, so that the page tells its line from the others."""
        return stroked_box(style, 12, sides=joined, between="FF0000")

    joined = (*BOX_SIDES, "between")
    body = (labelled_case(1, "double on all four sides, 1.5 pt")
            + para(run("C01 the paragraph with borders"), borders=stroked_box("double", 12))
            + para(run("C01 the paragraph after it"))
            + labelled_case(2, "two paragraphs, double with w:between, 1.5 pt")
            + "".join(pair(2, stroked_box("double", 12, sides=joined)))
            + para(run("C02 the paragraph after them")))
    for n, (said, borders) in enumerate((
            ("double with w:between, 1.5 pt", stroked_box("double", 12, sides=joined)),
            ("single with red w:between", told_apart("single")),
            ("double without w:between, 1.5 pt", stroked_box("double", 12)),
            ("double with red w:between", told_apart("double"))), 3):
        body += (labelled_case(n, f"two paragraphs, the page ends between them, {said}",
                               page_break_before=True)
                 + plain_lines(n, 1, 32)
                 + "".join(pair(n, borders))
                 + para(run(f"C{n:02d} the paragraph after them")))
    return exact_20_doc(
        "E-para-border-double",
        "Paragraph borders in double, 1.5 pt, w:space 1 above and below and 4 beside: on all "
        "four sides of a paragraph; around two paragraphs with w:between, whether its lines "
        "nest as two frames at the corners; and where a page ends between the two, which lines "
        "Word draws below the first and above the second, with w:between in the colour of the "
        "others and in red, beside single and double without w:between",
        body + para(run("End of the document.")),
    )


PATTERNS = ("horzStripe", "vertStripe", "reverseDiagStripe", "diagStripe", "horzCross",
            "diagCross", "thinHorzStripe", "thinVertStripe", "thinReverseDiagStripe",
            "thinDiagStripe", "thinHorzCross", "thinDiagCross", "pct12", "pct37")
PATTERN_WIDTH = 2880


def patterned(pattern: str, color: str = "000000", fill: str = "auto") -> str:
    """A w:shd of this pattern in color on fill."""
    return f'<w:shd w:val="{pattern}" w:color="{color}" w:fill="{fill}"/>'


def shading_patterns() -> Doc:
    tall = spacing(line=("exact", 72))
    red = ("FF0000", "FFFF00")
    ids = itertools.count(1)

    def filled_paragraph(value: str, shading: str, height: str = tall) -> str:
        return para(run(value), shading=shading, space=height,
                    ind={"right": TEXT_W - PATTERN_WIDTH})

    def case(label: str, content: Callable[[str], str], new_page: bool = False) -> str:
        n = next(ids)
        return (labelled_case(n, label, space=spacing(before=12), page_break_before=new_page)
                + content(f"C{n:02d}"))

    def both(pattern: str) -> Callable[[str], str]:
        row = Row(((para(run("cell")), patterned(pattern)),),
                  '<w:trHeight w:val="1440" w:hRule="exact"/>')
        return lambda name: (
            filled_paragraph(f"{name} paragraph", patterned(pattern)) + spacer(8)
            + propertied_table(table_props(measure("tblW", PATTERN_WIDTH), FIXED), [row],
                               [PATTERN_WIDTH]))

    def runs(pattern: str) -> Callable[[str], str]:
        size = '<w:sz w:val="48"/><w:szCs w:val="48"/>'
        return lambda name: para(
            styled_run(f"{name} black", size + patterned(pattern)) + run("  ", size=24)
            + styled_run(f"{name} red on yellow", size + patterned(pattern, *red)))

    body = "".join(case(f"{pattern}, black on no fill, a paragraph and a table cell of 72 pt",
                        both(pattern), k > 0 and k % 3 == 0) for k, pattern in enumerate(PATTERNS))
    body += "".join(case(
        f"{pattern}, red on yellow, a paragraph of 72 pt",
        lambda name, pattern=pattern: filled_paragraph(name, patterned(pattern, *red)), new_page)
        for pattern, new_page in (("diagStripe", True), ("thinHorzStripe", False)))
    body += "".join(case(f"{pattern} on two runs of 24 pt, black on no fill and red on yellow",
                         runs(pattern)) for pattern in ("diagStripe", "thinHorzStripe"))
    body += case("thinHorzStripe, black on no fill, two paragraphs of 72 pt, 10.3 pt apart",
                 lambda name: filled_paragraph(f"{name} upper", patterned("thinHorzStripe"))
                 + spacer(10.3)
                 + filled_paragraph(f"{name} lower", patterned("thinHorzStripe")))
    return Doc(
        "E-shading-patterns",
        "How Word draws the patterns of w:shd: the twelve of stripes and crosses, pct12 and "
        "pct37, black on no fill, each on a paragraph with a line of exactly 72 pt, 144 pt wide, "
        "and in a table cell of that size; diagStripe and thinHorzStripe in red on yellow, and "
        "on runs of text; and thinHorzStripe on two paragraphs 10.3 pt apart, which shows "
        "whether a pattern starts at its box or at the page",
        body + para(run("End of the document.")),
        run_default_fonts=LIBERATION_FONTS,
    )


def bar(eighths: int, space: int) -> str:
    return f'<w:bar w:val="single" w:sz="{eighths}" w:space="{space}" w:color="FF0000"/>'


def barred(n: int, borders: str, first: int = 1, last: int = 3) -> str:
    """A paragraph of lines numbered first to last with these children of its w:pBdr."""
    return para(lines([f"C{n:02d} line {k}" for k in range(first, last + 1)]),
                borders=f"<w:pBdr>{borders}</w:pBdr>")


def para_border_bar() -> Doc:
    def sides(*names: str) -> str:
        return "".join(border(side).replace('w:space="0"', 'w:space="4"') for side in names)

    def in_cell(n: int) -> str:
        return propertied_table(
            table_props(measure("tblW", 6000), SIX_LINES, FIXED),
            [Row((barred(n, bar(12, 4)), para(run(f"C{n:02d} the cell beside it"))))],
            [3000, 3000])

    cases = [
        ("w:bar single 0.5 pt, w:space 4", lambda n: barred(n, bar(4, 4))),
        ("w:bar single 1.5 pt, w:space 4", lambda n: barred(n, bar(12, 4))),
        ("w:bar single 3 pt, w:space 4", lambda n: barred(n, bar(24, 4))),
        ("w:bar single 1.5 pt, w:space 0", lambda n: barred(n, bar(12, 0))),
        ("w:bar single 1.5 pt, w:space 10", lambda n: barred(n, bar(12, 10))),
        ("w:bar 1.5 pt, w:space 4, and a left border", lambda n: barred(
            n, sides("left") + bar(12, 4))),
        ("w:bar 1.5 pt, w:space 4, and borders on all four sides", lambda n: barred(
            n, sides(*BOX_SIDES) + bar(12, 4))),
        ("w:bar 1.5 pt, w:space 4, on two paragraphs that follow each other",
         lambda n: barred(n, bar(12, 4), 1, 2) + barred(n, bar(12, 4), 3, 4)),
        ("w:bar 1.5 pt, w:space 4, in a table cell", in_cell),
    ]
    body = "".join(labelled_case(n, label, space=spacing(before=12)) + make(n)
                   for n, (label, make) in enumerate(cases, 1))
    return Doc(
        "E-para-border-bar",
        "Whether and where Word draws the border w:bar of a paragraph's w:pBdr, single and red: "
        "at 0.5, 1.5 and 3 pt, 0, 4 and 10 pt from the text, with a black left border, with four "
        "of them, on two paragraphs that follow each other and in a table cell; the margins of "
        "facing pages not mirrored",
        body + para(run("End of the document.")),
        run_default_fonts=LIBERATION_FONTS,
    )


def para_border_bar_mirror() -> Doc:
    body = "".join(
        labelled_case(n, f"w:bar single 1.5 pt, w:space 4, on an {parity} page, and a paragraph "
                      "without it", page_break_before=n > 1)
        + barred(n, bar(12, 4)) + para(run(f"C{n:02d} the paragraph without borders"))
        for n, parity in enumerate(("odd", "even"), 1))
    return Doc(
        "E-para-border-bar-mirror",
        "On which side Word draws the border w:bar of a paragraph on an odd and on an even page "
        "when the margins of facing pages are mirrored (w:mirrorMargins), the inside margin 108 "
        "pt and the outside one 72 pt",
        body + para(run("End of the document.")),
        run_default_fonts=LIBERATION_FONTS,
        mirror_margins=True,
        last_section=section(sides=(2160, MARGIN)),
    )


# What the layout engine needs to know of tables tied by merged cells, notes and nested tables
# that go on to another page, and of floating objects in cells: Liberation Serif 11 pt in lines
# of exactly 14 pt without space or widow control. The text that a page may cut is of numbered
# words, a letter and three digits, so that a page shows with which word it starts; each case has
# a letter of its own and a section of its own on a new page. A page of 20 lines holds 280 pt.
# Tied rows: #1031; the rest of a note on a page of another width: #1033; nested tables: #512;
# objects in cells: #1032, a floating table in one: #933.
EXACT_14 = spacing(before=0, after=0, line=("exact", 14))
TWENTY_LINES = {"size": (PAGE_W, 20 * 280 + 2 * MARGIN)}


def exact_14_doc(name: str, purpose: str, body: str, mode: int = 15, **options) -> Doc:
    """A document of these lines; the name has the mode after it, when it is not 15, and the
    purpose names it when the document has a twin of another mode."""
    return Doc(name if mode == 15 else f"{name}-{mode}", purpose, body, mode=mode,
               run_default_fonts=SERIF_FONTS,
               normal_props=ppr(widow_control=False, space=EXACT_14), **options)


def numbered_words(letter: str, first: int, count: int) -> str:
    """count words from <letter><first>, such as "a001 a002"."""
    return " ".join(f"{letter}{k:03d}" for k in range(first, first + count))


def cases_in_sections(cases: list[tuple[str, str]], properties: str) -> str:
    """Each case, its label's text and its content, which ends in a paragraph, in a section of
    these properties; the last case's are the document's last section's."""
    return "".join(
        content if n == len(cases) else ending_section(content, properties)
        for n, content in enumerate((para(run(f"Case {n:02d}: {label}")) + content
                                     for n, (label, content) in enumerate(cases, 1)), 1))


def lines_above(n: int, count: int) -> str:
    """The lines of case n between its label, line 1 of the page, and what starts below line
    count."""
    return "".join(para(run(f"C{n:02d} line {k:02d}")) for k in range(2, count + 1))


# The columns of 100, 170 and 170 pt of E-table-vmerge-pages, and how many numbered words a line
# holds in a cell of each.
MERGED_GRID = [2000, 3400, 3400]
WORDS_IN_LINE = {2000: 3, 3400: 6}
VMERGE_LETTERS = "abcdeghknp"


def table_vmerge_pages(mode: int = 15) -> Doc:
    def words(n: int, column: int, first: int, count: int) -> str:
        """count lines of a cell in this column (0 to 2), whose words count from 001, 201 or
        401; first is the line of the column's text it starts with."""
        a_line = WORDS_IN_LINE[MERGED_GRID[column]]
        return para(run(numbered_words(VMERGE_LETTERS[n - 1],
                                       200 * column + 1 + a_line * first, a_line * count)))

    def table(n: int, above: int, heights: list[int], merges: dict[int, tuple[int, int, int]],
              align: str = "", header: bool = False, row_props: dict[int, str] | None = None,
              ) -> str:
        """Rows of heights lines under above lines of the page. merges gives for a column its
        first and last merged row, from 1, and the lines of the merged cell's text."""
        rows = []
        if header:
            rows.append(Row(tuple(para(run(f"C{n:02d} head {c}")) for c in "abc"),
                            "<w:tblHeader/>"))
        for r, height in enumerate(heights, 1):
            cells = []
            for column in range(3):
                first, last, count = merges.get(column, (0, 0, 0))
                before = sum(heights[:r - 1])
                if r == first:
                    cells.append((words(n, column, before, count), RESTART + align))
                elif first < r <= last:
                    cells.append((para(), GO_ON + align))
                elif column == 0:
                    cells.append(para(run(f"C{n:02d} row {r}")))
                else:
                    cells.append(words(n, column, before, height))
            rows.append(Row(tuple(cells), (row_props or {}).get(r, "")))
        return (lines_above(n, above)
                + propertied_table(table_props(measure("tblW", sum(MERGED_GRID)), SIX_LINES,
                                               FIXED), rows, MERGED_GRID)
                + para(run(f"C{n:02d} the line after the table")))

    six, whole = [3] * 6, {0: (1, 6, 1)}
    long_ = {0: (1, 6, 14)}
    cases = [
        ("6 rows of 3 lines tied in column 1, 1 line in the merged cell",
         table(1, 10, six, whole)),
        ("as case 01, 14 lines in the merged cell", table(2, 10, six, long_)),
        ("2 rows tied, of 2 and 12 lines, 1 line in the merged cell",
         table(3, 10, [2, 12], {0: (1, 2, 1)})),
        ("as case 03, row 2 with w:cantSplit",
         table(4, 10, [2, 12], {0: (1, 2, 1)}, row_props={2: "<w:cantSplit/>"})),
        ("2 rows of 1 line tied, 30 lines in the merged cell",
         table(5, 10, [1, 1], {0: (1, 2, 30)})),
        ("as case 02, w:vAlign center in the merged cell",
         table(6, 10, six, long_, align='<w:vAlign w:val="center"/>')),
        ("as case 02, w:vAlign bottom in the merged cell",
         table(7, 10, six, long_, align='<w:vAlign w:val="bottom"/>')),
        ("as case 01, a header row above the tied rows",
         table(8, 9, six, whole, header=True)),
        ("rows 1 to 4 tied in column 1, rows 2 to 5 in column 2",
         table(9, 10, [3, 3, 6, 3, 3], {0: (1, 4, 1), 1: (2, 5, 1)})),
        ("as case 01, nothing merged (to compare)", table(10, 10, six, {})),
    ]
    own = section(**TWENTY_LINES)
    return exact_14_doc(
        "E-table-vmerge-pages",
        "Where Word cuts a table when rows tied by a vertically merged cell (w:vMerge) stand at "
        "the foot of the page, and what becomes of the merged cell's text: 6 rows of 3 lines, "
        "with 1 and 14 lines in the merged cell, at its top, centre and bottom, and under a "
        "header row; a second row of 12 lines, with and without w:cantSplit; a merged cell "
        "longer than the page; two merged cells that overlap; and nothing merged; pages of 20 "
        f"lines; in compatibility mode {mode}",
        cases_in_sections(cases, own) + para(run("End of the document.")),
        mode=mode, last_section=own,
    )


# The notes of E-footnote-rest-width: 9 pt in lines of exactly 12 pt, on pages 400 pt tall with a
# body of 300 pt; 15 lines below the label leave a note about five lines under its separator.
# Where the next page or column has another width, the word the note goes on from starts no line
# of the note laid out again in that width, whether four, five or six lines stand on the first
# page: the first word on the next one tells the two readings apart.
REST_LINES = 15
NOTE_9 = {"space": spacing(before=0, after=0, line=("exact", 12)), "widow_control": False}


def rest_page(body: int = 300, left: int = 50, cols: str | None = None) -> str:
    """A section of a page 400 pt tall whose text is body points wide, left from the edge."""
    return section(size=(20 * (left + body + 50), 8000), margins=(1000, 1000),
                   sides=(20 * left, 1000), **({"cols": cols} if cols else {}))


def footnote_rest_width(mode: int = 15) -> Doc:
    # (label, the letter of the note's words, the words of each of its paragraphs, what else its
    # paragraphs have, the section with the reference and the one after it).
    page, wide = rest_page(), rest_page(480)
    two_columns = rest_page(440, cols=columns(2, widths=((3600, 400), (4800, None)),
                                              equal_width=False))
    twelve = [170]
    cases = [
        ("the next page's text 480 pt wide", "a", twelve, {}, page, wide),
        ("the next page's text 225 pt wide", "c", twelve, {}, page, rest_page(225)),
        ("as case 01, the note justified", "e", twelve, {"jc": "both"}, page, wide),
        ("as case 01, a first line indent of 36 pt", "z", twelve,
         {"ind": {"firstLine": 720}}, page, wide),
        ("as case 01, a note of three paragraphs", "t", [36, 90, 40], {}, page, wide),
        ("the text 200 pt wide, then 480 pt", "S", twelve, {}, rest_page(200), wide),
        ("the next page's left margin 100 pt", "P", twelve, {}, page, rest_page(300, 100)),
        ("columns of 180 and 240 pt", "F", [150], {}, two_columns, None),
        ("the next page the same (to compare)", "j", twelve, {}, page, page),
    ]
    body, notes = "", []
    for n, (label, letter, counts, props, own, after) in enumerate(cases, 1):
        first, texts = 1, []
        for count in counts:
            texts.append(numbered_words(letter, first, count))
            first += count
        notes.append(note(run(f" C{n:02d} {texts[0]}", size=9),
                          *(run(value, size=9) for value in texts[1:]), **NOTE_9, **props))
        # The paragraph with the reference ends column 1 too, so that no line stands under it.
        tail = "" if after else ('<w:r><w:br w:type="column"/></w:r>' + run(f"C{n:02d} column 2"))
        content = para(run(f"Case {n:02d}: {label}")) + "".join(
            para(run(f"C{n:02d} line {k:02d}")
                 + (note_reference(n) + tail if k == REST_LINES else ""))
            for k in range(1, REST_LINES + 1))
        if not after:
            content += para(run(f"C{n:02d} column 2, line 2"))
        body += ending_section(content, own)
        if after:
            content = "".join(para(run(f"C{n:02d} section 2, line {line}")) for line in (1, 2, 3))
            body += content if n == len(cases) else ending_section(content, after)
    return exact_14_doc(
        "E-footnote-rest-width",
        "How Word lays out the rest of a footnote that goes on, cut inside a paragraph, on a "
        "page whose text has another width: from the word it stopped at in the new width, or "
        "in the lines of the old one; from 300 pt to 480 and 225 pt and from 200 pt to 480, "
        "justified, with a first line indent, with three paragraphs, at another left margin, in "
        "a second column of another width, and on a page the same; the note 9 pt in lines of "
        f"exactly 12 pt; in compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode, footnotes=tuple(notes), last_section=page,
    )


# E-table-nested-pages: the outer table's columns, those of the tables in its first cell, and how
# many numbered words a line of their first column holds.
NESTED_OUTER = [6600, 2200]
NESTED_GRID = [3200, 2800]
NESTED_WORDS = 6


def table_nested_pages() -> Doc:
    letters = "abcdeghkn"

    def inner(n: int, heights: list[int], *, props: dict[int, str] | None = None,
              header: bool = False, borders: str = SIX_LINES,
              notes: dict[int, int] | None = None) -> str:
        """A table of rows of heights lines; notes gives the footnote of a row."""
        rows, at = [], 1
        if header:
            rows.append(Row((para(run(f"C{n:02d} inner head a")), para(run("inner head b"))),
                            "<w:tblHeader/>"))
        for r, height in enumerate(heights, 1):
            count = NESTED_WORDS * height
            rows.append(Row((para(run(numbered_words(letters[n - 1], at, count))),
                             para(run(f"C{n:02d} inner row {r}")
                                  + (note_reference(notes[r]) if r in (notes or {}) else ""))),
                            (props or {}).get(r, "")))
            at += count
        return propertied_table(table_props(measure("tblW", sum(NESTED_GRID)), borders, FIXED),
                                rows, NESTED_GRID)

    def outer(n: int, above: int, nested: str, *, props: str = "", header: bool = False) -> str:
        """The outer table under above lines of the page."""
        rows = [Row((para(run(f"C{n:02d} above the inner table")) + nested
                     + para(run(f"C{n:02d} below the inner table")),
                     para(run(f"C{n:02d} beside it"))), props)]
        if header:
            rows.insert(0, Row((para(run(f"C{n:02d} outer head a")), para(run("outer head b"))),
                               "<w:tblHeader/>"))
        return (lines_above(n, above)
                + propertied_table(table_props(measure("tblW", sum(NESTED_OUTER)), SIX_LINES,
                                               FIXED), rows, NESTED_OUTER)
                + para(run(f"C{n:02d} the line after the table")))

    def side_by_side(n: int) -> str:
        """Two inner tables of one column, rows of 1 line beside rows of 3."""
        def one(first: int, height: int, count: int) -> str:
            rows = [Row((para(run(numbered_words(letters[n - 1], first + 7 * height * r,
                                                 7 * height))),)) for r in range(count)]
            return propertied_table(table_props(measure("tblW", 3800), SIX_LINES, FIXED), rows,
                                    [3800])
        cells = tuple(para(run(f"C{n:02d} above table {side}")) + table_
                      + para(run(f"C{n:02d} below table {side}"))
                      for side, table_ in (("a", one(1, 1, 12)), ("b", one(201, 3, 4))))
        return (lines_above(n, 13)
                + propertied_table(table_props(measure("tblW", 8800), SIX_LINES, FIXED),
                                   [Row(cells)], [4400, 4400])
                + para(run(f"C{n:02d} the line after the table")))

    cant_split = "<w:cantSplit/>"
    cases = [
        ("the cut in the inner table's row 2 of 6 lines", outer(1, 13, inner(1, [2, 6, 2]))),
        ("as case 01, w:cantSplit in that row",
         outer(2, 13, inner(2, [2, 6, 2], props={2: cant_split}))),
        ("a header row in the inner table, the cut between its rows",
         outer(3, 13, inner(3, [2] * 7, header=True))),
        ("as case 03, a header row in the outer table too",
         outer(4, 12, inner(4, [2] * 7, header=True), header=True)),
        ("two inner tables in one row, their rows of 1 and of 3 lines", side_by_side(5)),
        ("w:cantSplit in the outer row, the inner table of 8 rows",
         outer(6, 13, inner(6, [1] * 8), props=cant_split)),
        ("footnotes of rows 2 and 9 of the inner table",
         outer(7, 10, inner(7, [1] * 12, notes={2: 1, 9: 2}))),
        ("the inner table with lines between its rows only",
         outer(8, 12, inner(8, [2] * 7, borders=side_lines("tblBorders", "insideH")))),
        ("the inner table with lines on its four sides only",
         outer(9, 12, inner(9, [2] * 7, borders=side_lines("tblBorders", FOUR_SIDES)))),
    ]
    own = section(**TWENTY_LINES)
    return exact_14_doc(
        "E-table-nested-pages",
        "How Word cuts a table in a table's cell at the foot of the page: inside a row of 6 "
        "lines, with and without w:cantSplit; whether its header row is repeated, without and "
        "with one in the outer table; two such tables side by side with rows of 1 and 3 lines; "
        "in an outer row with w:cantSplit; where the footnotes of its rows stand; and which "
        "lines it has at the cut when it has only those between its rows or only the outer "
        "ones; pages of 20 lines",
        cases_in_sections(cases, own) + para(run("End of the document.")),
        footnotes=tuple(note(run(f" C07 the note of inner row {r}"), space=EXACT_12,
                             widow_control=False) for r in (2, 9)),
        last_section=own,
    )


# E-anchor-cells: a table of 2 by 2 cells of 200 pt and a grey picture of 60 x 40 pt.
CELLS_GRID = [4000, 4000]
CELL_PICTURE = ("image1.png", grey_png(120, 80))
CELL_PICTURE_SIZE = (60, 40)


def anchor_cells() -> Doc:
    letters = "frtjbdghknpquCELMSmZ"
    ids = itertools.count(1)

    def picture(across: tuple[str, float | str] = ("column", 0),
                down: tuple[str, float | str] = ("paragraph", 0),
                size: tuple[float, float] = CELL_PICTURE_SIZE, wrap: str = wrap_square(),
                **options) -> str:
        return floating_picture(next(ids), size, across, down, wrap=wrap, **options)

    def table(n: int, anchor: str, *, column: int = 0, count: int = 45, tail: str = "") -> str:
        """The table with anchor, a run, first in the cell of row 1 and this column; count
        words in that cell and as many in the one beside it, then tail."""
        cells = [para(run(numbered_words(letters[n - 1], first, count))) for first in (1, 201)]
        cells[column] = para(anchor + run(numbered_words(
            letters[n - 1], 1 + 200 * column, count))) + tail
        return propertied_table(
            table_props(measure("tblW", sum(CELLS_GRID)), SIX_LINES, FIXED),
            [Row(tuple(cells)), Row((para(run(f"C{n:02d} row 2, cell 1")),
                                     para(run(f"C{n:02d} row 2, cell 2"))))], CELLS_GRID)

    def case(n: int, table_xml: str, above: int = 3) -> str:
        return (lines_above(n, above) + table_xml
                + para(run(f"C{n:02d} the line after the table")))

    def placed(n: int, across: tuple[str, float | str],
               down: tuple[str, float | str] = ("paragraph", 14)) -> str:
        """In the second cell, not wrapped."""
        return case(n, table(n, picture(across, down, wrap="<wp:wrapNone/>"), column=1))

    def cut(n: int, anchored: int) -> str:
        """A row of three paragraphs of 40 words, the picture anchored in one of them."""
        def paragraph(k: int) -> str:
            words = run(numbered_words(letters[n - 1], 1 + 40 * k, 40))
            return para((picture() if k == anchored else "") + words)
        rows = [Row(("".join(map(paragraph, range(3))), para(run(f"C{n:02d} row 1, cell 2")))),
                Row((para(run(f"C{n:02d} row 2, cell 1")), para(run(f"C{n:02d} row 2, cell 2"))))]
        return case(n, propertied_table(
            table_props(measure("tblW", sum(CELLS_GRID)), SIX_LINES, FIXED), rows, CELLS_GRID),
            above=10)

    box = shape_run(anchored_drawing(
        next(ids), *CELL_PICTURE_SIZE, wps_shape(*CELL_PICTURE_SIZE, para(run("Box")),
                                                 insets=(4, 4, 4, 4)),
        across=("column", 0), down=("paragraph", 0), wrap=wrap_square()))
    floated = anchored_table("C19", FROM_TEXT + ' w:vertAnchor="text" w:tblpX="1" w:tblpY="1"',
                             wide=1600)
    in_table = Row((floated + para(run(numbered_words(letters[18], 1, 45))),
                    para(run(numbered_words(letters[18], 201, 45)))))
    cases = [
        ("wrapped square at the left of a cell, 45 words", case(1, table(1, picture()))),
        ("as case 01, the picture 70 pt down", case(2, table(2, picture(down=("paragraph", 70))))),
        ("as case 01, the picture 60 x 120 pt, 4 words",
         case(3, table(3, picture(size=(60, 120)), count=4))),
        ("wrapped top and bottom", case(4, table(4, picture(wrap=TOP_AND_BOTTOM)))),
        ("not wrapped, 170 pt across and 20 pt down, past the cell's edges, 4 words",
         case(5, table(5, picture(("column", 170), ("paragraph", 20), wrap="<wp:wrapNone/>"),
                       count=4))),
        ("in cell 2, not wrapped, 20 pt across from margin", placed(6, ("margin", 20))),
        ("in cell 2, not wrapped, 20 pt across from page", placed(7, ("page", 20))),
        ("in cell 2, not wrapped, 30 pt down from margin",
         placed(8, ("column", 20), ("margin", 30))),
        ("in cell 2, not wrapped, 30 pt down from page", placed(9, ("column", 20), ("page", 30))),
        ("in cell 2, not wrapped, aligned right to column", placed(10, ("column", "right"))),
        ("in cell 2, not wrapped, aligned center to column", placed(11, ("column", "center"))),
        ("in cell 2, not wrapped, aligned right to margin", placed(12, ("margin", "right"))),
        ("in cell 2, not wrapped, aligned center to margin", placed(13, ("margin", "center"))),
        # The page's column starts 200 pt left of this cell.
        ('as case 01, in cell 2, layoutInCell="0"',
         case(14, table(14, picture(layout_in_cell=False), column=1))),
        ("as case 01, a text box of 60 x 40 pt", case(15, table(15, box))),
        ("a row cut between pages, the anchor above the cut", cut(16, 0)),
        ("a row cut between pages, the anchor below the cut", cut(17, 2)),
        ("as case 01, the table in a footnote",
         para(run("C18 the line with the reference") + note_reference(1))),
        ("a floating table of 80 x 60 pt at the left of a cell",
         case(19, propertied_table(
             table_props(measure("tblW", sum(CELLS_GRID)), SIX_LINES, FIXED),
             [in_table, Row((para(run("C19 row 2, cell 1")), para(run("C19 row 2, cell 2"))))],
             CELLS_GRID))),
        ("as case 01, the table in the header", para(run("C20 the text"))),
    ]
    # The case of the header last, since later sections would take its header over.
    own = section(**TWENTY_LINES)
    body = "".join(ending_section(para(run(f"Case {n:02d}: {label}")) + content, own)
                   for n, (label, content) in enumerate(cases[:-1], 1))
    header = header_part("header1.xml", para(run("C20 the header above the table"))
                         + table(20, picture()) + para(run("C20 the header below the table")))
    return exact_14_doc(
        "E-anchor-cells",
        "Floating objects in a cell of a table of 2 by 2 cells of 200 pt: a picture of 60 x 40 pt "
        "wrapped square beside the cell's text and reaching below it, one of 60 x 120 pt, wrapped "
        "top and bottom, and past the cell's edges; placed 20 pt across from and 30 pt down from "
        "the margin and the page, and aligned right and centred to the column and the margin; "
        "with layoutInCell 0 in the second cell; a text box; a picture in a row cut between "
        "pages, in a footnote and in a header; and a floating table: where each stands, how high "
        "the row is and which text goes around it",
        body + para(run(f"Case {len(cases):02d}: {cases[-1][0]}")) + cases[-1][1]
        + para(run("End of the document.")),
        media=(CELL_PICTURE,),
        headers=(header,),
        footnotes=(note(run(" C18 the note above the table"), space=EXACT_12, widow_control=False)
                   + table(18, picture())
                   + para(run("C18 the note below the table"), p_style="FootnoteText",
                          space=EXACT_12, widow_control=False),),
        last_section=section(refs=HEADER_REFS[:1], **TWENTY_LINES),
    )


# What E-table-float-pages leaves open of a floating table that passes the foot of its page
# (#1003). A page holds 34 lines of exactly 20 pt and 17.9 pt more.
def table_float_cut(mode: int = 15) -> Doc:
    from_text = FROM_TEXT + ' w:vertAnchor="text" w:tblpX="1" w:tblpY="1"'

    def table(rows: list[Row], position: str = from_text, wide: int = 4000,
              overlap: str = "") -> str:
        never = (f'<w:tblOverlap w:val="{overlap}"/>',) if overlap else ()
        return propertied_table(
            table_props(f"<w:tblpPr {position}/>", *never, measure("tblW", wide), SIX_LINES,
                        FIXED), rows, [wide])

    def tall(name: str, heights: list[int]) -> list[Row]:
        """Rows that may split, of so many lines each."""
        return [Row((para(lines([f"{name} r{r:02d} line {k:02d}" for k in range(1, count + 1)])),))
                for r, count in enumerate(heights, 1)]

    def exact(name: str, count: int, first: int = 20) -> list[Row]:
        """count rows of one line, exactly 20 pt high, the first one first points."""
        return [Row((para(run(f"{name} r{r:02d}")),),
                    f'<w:trHeight w:val="{20 * (first if r == 1 else 20)}" w:hRule="exact"/>')
                for r in range(1, count + 1)]

    def after(n: int, reference: str = "") -> str:
        return (para(run(f"C{n:02d} the paragraph after the table") + reference)
                + plain_lines(n, 1, 5, word="after"))

    def heading(n: int) -> str:
        return para(run(f"C{n:02d} heading kept with the next"), keep_next=True)

    def pair(n: int, second: int) -> str:
        """Two tables of 100 pt, 5 pt from the margin and second twips, on one height."""
        place = 'w:vertAnchor="page" w:horzAnchor="margin" w:tblpX="{}" w:tblpY="3000"'
        return (table(exact(f"C{n:02d} A", 3), place.format(100), 2000, "never") + para()
                + table(exact(f"C{n:02d} B", 3), place.format(second), 2000, "never")
                + para(run(wrap_text(n))))

    cases = [
        ("24 lines, then rows of 1, 1, 10 and 1 lines that may split", 24,
         table(tall("C01", [1, 1, 10, 1])) + after(1)),
        ("24 lines, then a table of one cell of 14 lines", 24,
         table(tall("C02", [14])) + after(2)),
        ("24 lines, 39 rows, then a paragraph with a footnote of 3 lines", 24,
         table(exact("C03", 39)) + after(3, note_reference(1))),
        ("as case 03, 42 rows, which leave 37.9 pt below the last one", 24,
         table(exact("C04", 42)) + after(4, note_reference(2))),
        ("31 lines, a heading with keepNext, then a first row of 60 pt", 31,
         heading(5) + table(exact("C05", 6, first=60)) + after(5)),
        ("23 lines, a heading with keepNext, then 20 rows", 23,
         heading(6) + table(exact("C06", 20)) + after(6)),
        ("tables A and B whose edges touch, w:tblOverlap never, no distances", 1, pair(7, 2100)),
        ("as case 07, B 5 pt further left", 1, pair(8, 2000)),
        ("28 lines, 10 rows, then 12 lines with keepLines", 28,
         table(exact("C09", 10)) + block_lines("C09 kept", 12, keep_lines=True)),
    ]
    body = "".join(
        para(run(f"Case {n:02d}: {label}"), page_break_before=n > 1)
        + plain_lines(n, 1, filler) + content
        for n, (label, filler, content) in enumerate(cases, 1))
    suffix = "" if mode == 15 else f"-{mode}"
    return exact_20_doc(
        f"E-table-float-cut{suffix}",
        "How Word cuts a floating table at the foot of its page: a row of 10 lines that may "
        "split and a table of one cell of 14; with a footnote of 3 lines in the paragraph after "
        "it, which the last rows leave room for or not; under a heading kept with the next, "
        "when the first row goes to the next page and when it does not; and before a paragraph "
        "of 12 lines kept together; and whether two tables with w:tblOverlap never and no "
        "distances from the text stand side by side when their edges touch; in compatibility "
        f"mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
        footnotes=tuple(note(field_lines(f"C{n:02d} note", 3, {}, lead=" "), space=EXACT_20,
                             widow_control=False) for n in (3, 4)),
    )


# Horizontal rules in cells of 200 pt in modes 12 and 14 (#1035), where a rule may be measured
# against its cell: in mode 15 Word's reference of E-rule-cell-width measures it against the
# section's text. Word ignores the width in the style of the rules there, which all have
# o:hrstd "t" and none o:hrpct 0, so the width of 60 pt is asked with o:hrpct 0 too, and without
# o:hrstd. The tables stand 144 pt from the margin, as in that document.
MERGED_RULE_GRID = [2000, 2000, 2000]


def rule_cell_modes(mode: int) -> Doc:
    after_rule = para(run("Text after the rule"))
    in_cell = f"in a cell of {RULE_CELL / 20:g} pt"
    ids = itertools.count(1025)

    def rule(share: int | None = None, points: int = 0, std: str | None = "t",
             align: str = "center", **props) -> str:
        return para(written_rule(next(ids), std, share, points, align), **props) + after_rule

    def merged(kind: str, share: int | None) -> str:
        """A row whose first cell takes two columns of 100 pt, and a row of three cells."""
        first, second, third = MERGED_RULE_GRID
        if kind == "gridSpan":
            row = [cell(rule(share), width(first + second, "dxa") + '<w:gridSpan w:val="2"/>')]
        else:
            row = [cell(rule(share), width(first, "dxa") + '<w:hMerge w:val="restart"/>'),
                   cell(para(), width(second, "dxa") + "<w:hMerge/>")]
        row.append(cell(para(run("Column 3")), width(third, "dxa")))
        below = [cell(para(run(f"Column {k}")), width(size, "dxa"))
                 for k, size in enumerate(MERGED_RULE_GRID, 1)]
        return rule_table([row, below], MERGED_RULE_GRID, tbl_w=(sum(MERGED_RULE_GRID), "dxa"),
                          fixed=True, ind=RULE_INDENT)

    asked = [(f"no width, aligned {name}", {"align": align}) for name, align in RULE_ALIGNS]
    asked += [(f"o:hrpct {share}", {"share": share}) for share in (500, 750)]
    asked += [("a width of 60 pt", {"points": 60}),
              ("a width of 60 pt, o:hrpct 0", {"points": 60, "share": 0}),
              ("a width of 60 pt, o:hrpct 0, no o:hrstd", {"points": 60, "share": 0, "std": None}),
              ("no width, indented 36 pt left and 18 pt right",
               {"ind": {"left": 720, "right": 360}})]
    cases = []
    for label, options in asked:
        cases.append((f"in the body, {label}", rule(**options)))
        cases.append((f"{in_cell}, {label}", cell_table(rule(**options), RULE_CELL, RULE_INDENT)))
    for kind in ("gridSpan", "hMerge"):
        for label, share in (("no width", None), ("o:hrpct 500", 500)):
            cases.append((f"in a cell of two columns of 100 pt, w:{kind}, {label}",
                          merged(kind, share)))
    # The text boxes with an mc:Fallback in VML, as Word writes them: a document of mode 12 is
    # one Word 2007 reads, which knows VML alone.
    for k, (where, content) in enumerate((
            ("in a text box of 300 pt", rule),
            (f"{in_cell} in a text box of 300 pt",
             lambda: cell_table(rule(), RULE_CELL, None) + para()))):
        drawing = inline_drawing(next(ids), 300, 60, wps_shape(300, 60, content()))
        box = vml_box(f"box{k + 1}", "width:300pt;height:60pt", content(), first=k == 0)
        cases.append((f"{where}, no width", para(shape_run(
            drawing, fallback=box.removeprefix("<w:r>").removesuffix("</w:r>")))))
    in_header = [("in the header, no width", rule()),
                 (f"{in_cell} in the header, no width",
                  cell_table(rule(), RULE_CELL, RULE_INDENT))]

    def labelled(first: int, those: list[tuple[str, str]]) -> str:
        return "".join(labelled_case(n, label, space=spacing(before=6),
                                     page_break_before=n in (11, 19))
                       + content + para(run(f"After case {n:02d}."))
                       for n, (label, content) in enumerate(those, first))

    return Doc(
        f"E-rule-cell-modes-{mode}",
        "How wide Word draws a horizontal rule (VML o:hr) in a table cell of 200 pt, 144 pt from "
        "the margin, before mode 15, and the same in the body: without a width, aligned left, "
        "centre and right; with o:hrpct 500 and 750; with a width of 60 pt, alone, with o:hrpct "
        "0 and without o:hrstd; in a paragraph indented 36 and 18 pt; in a cell merged with "
        "w:gridSpan and with w:hMerge; in a text box; and in a header (#1035); in "
        f"compatibility mode {mode}",
        labelled(1, cases)
        + para(run("The cases below this line stand in the header of the next page."),
               sect=section())
        + para(run("End of the document.")),
        mode=mode,
        headers=(header_part("header1.xml", labelled(len(cases) + 1, in_header)),),
        last_section=section(refs=HEADER_REFS[:1]),
    )


# What a turned frame changes for the text around a picture (#962; Word takes the turned frame
# at 90 and 270 degrees and the upright one at 30, as E-picture-turned shows in modes 14 and
# 15): E-picture-turned-12 asks it of the mode of Word 2007, the two documents below ask which
# frame wp:align places on the margins, and whether a wrapping polygon turns with its picture.
# A frame of 144 x 48 pt turned by 90 degrees about its centre is 48 pt wide and 144 pt high,
# 48 pt right of the upright frame's left side and 48 pt above its top: aligned left, the
# picture stands at the margin if its turned frame is aligned, else 48 pt to the right of it.
TURNED_ALIGNED_SIZE = (144, 48)
TURNED_ALIGNED_DOWN = 62
# On every side, so that each frame, with these effects or without them, puts the picture
# elsewhere.
TURNED_ALIGNED_EFFECTS = (12, 12, 12, 12)


def picture_turned_aligned() -> Doc:
    width, height = TURNED_ALIGNED_SIZE
    # (label, across, down, effects, space above the anchor paragraph, sentences of its text)
    cases = [
        ("aligned left, 62 pt below the paragraph's top", "left",
         ("paragraph", TURNED_ALIGNED_DOWN), (0, 0, 0, 0), 0, 30),
        ("aligned right, 62 pt below the paragraph's top", "right",
         ("paragraph", TURNED_ALIGNED_DOWN), (0, 0, 0, 0), 0, 30),
        ("aligned center and top", "center", ("margin", "top"), (0, 0, 0, 0), 0, 30),
        # Its text starts 408.65 pt down the page, above every reading of the picture's top.
        ("aligned center and bottom", "center", ("margin", "bottom"), (0, 0, 0, 0), 396, 31),
        ("aligned left and top, effectExtent 12 pt on every side", "left", ("margin", "top"),
         TURNED_ALIGNED_EFFECTS, 0, 30),
    ]
    body = ""
    for n, (label, across, down, effects, before, sentences) in enumerate(cases, 1):
        picture = picture_run(anchored_drawing(
            n, width, height,
            drawing_picture("image1.png", width, height, turn=' rot="5400000"'),
            across=("margin", across), down=down, wrap=wrap_square(), effects=effects))
        body += (para(run(f"Case {n:02d}: {label}"), keep_next=True, page_break_before=n > 2)
                 + para(picture + run(wrap_text(n, sentences)),
                        space=spacing(before=before, after=24)))
    return Doc(
        "E-picture-turned-aligned",
        "Which frame Word aligns on the margins, the turned or the upright one, for a floating "
        "picture of 144 x 48 pt turned by 90 degrees and wrapped square (wp:align left, right, "
        "center, top and bottom), and whether its effectExtent counts there",
        body + para(run("End of the document.")),
        run_default_fonts=LIBERATION_FONTS,
        media=(PATTERN_PICTURE,),
        last_section=section(size=LETTER),
    )


# An L without symmetry, the picture and its wrapping polygon: a bar of 36 pt at the left of the
# frame of 144 x 96 pt and one of 24 pt at its bottom. Upright, its right side is narrow above
# and wide below; turned by 90 degrees it is wide above and narrow below; the frame's side is
# straight. The frame starts 36 pt left of the margin, which leaves no text at its left.
TURNED_L = ((0, 0), (0, 21600), (21600, 21600), (21600, 16200), (5400, 16200), (5400, 0), (0, 0))
TURNED_L_PICTURE = ("image1.png",
                    bitmap_png([[x < 3 or y >= 6 for x in range(12)] for y in range(8)], 12))
TURNED_L_SIZE = (144, 96)
TURNED_L_PLACE = (-36, 40)


def picture_turned_tight() -> Doc:
    width, height = TURNED_L_SIZE
    across, down = TURNED_L_PLACE
    cases = [
        ("tight, an L as polygon, not turned", "", (0, 0, 0, 0)),
        ("tight, an L as polygon, rot 1800000 (30 degrees)", ' rot="1800000"', (0, 0, 0, 0)),
        ("tight, an L as polygon, rot 5400000 (90 degrees)", ' rot="5400000"', (0, 0, 0, 0)),
        # As Word saves a picture turned by 90 degrees.
        ("tight, an L as polygon, rot 5400000, effectExtent t and b 24 pt", ' rot="5400000"',
         (0, 24, 0, 24)),
    ]
    body = ""
    for n, (label, turn, effects) in enumerate(cases, 1):
        picture = picture_run(anchored_drawing(
            n, width, height, drawing_picture("image1.png", width, height, turn=turn),
            across=("margin", across), down=("paragraph", down),
            wrap=wrap_tight(TURNED_L, True), effects=effects))
        body += (para(run(f"Case {n:02d}: {label}"), keep_next=True, page_break_before=n == 3)
                 + para(picture + run(wrap_text(n, 34)), space=spacing(after=24)))
    return Doc(
        "E-picture-turned-tight",
        "Whether the wrapping polygon (wp:wrapPolygon) of a picture wrapped tight turns with "
        "it: an L without symmetry on a picture of 144 x 96 pt that shows the same L, not "
        "turned, turned by 30 and by 90 degrees, and by 90 degrees with the effectExtent of "
        "24 pt above and below that Word writes",
        body + para(run("End of the document.")),
        run_default_fonts=LIBERATION_FONTS,
        media=(TURNED_L_PICTURE,),
        last_section=section(size=LETTER),
    )


def vml_picture_turned(mode: int = 15) -> Doc:
    # As E-picture-turned's cases of DrawingML: a floating frame of 144 x 72 pt, 72 pt from the
    # margin and 40 pt below its paragraph's top, with text around it, and one in a line.
    turns = (("not turned (to compare)", ""), ("rotation:90", ";rotation:90"),
             ("rotation:30", ";rotation:30"))
    width, height = PATTERN_SIZE
    body = ""
    for n, (said, turn) in enumerate(turns, 1):
        picture = vml_floating("image1.png", f"r{n}", PATTERN_SIZE, n, ("margin", TURNED_ACROSS),
                               ("text", TURNED_DOWN), turn, wrap="square", first=n == 1)
        body += (labelled_case(n, f"VML, floating, w10:wrap square, {said}",
                               page_break_before=n == 3)
                 + para(picture + run(wrap_text(n, 28)))
                 + para(run(f"C{n:02d} the paragraph below"), space=spacing(after=24)))
    for n, (said, turn) in enumerate(turns, len(turns) + 1):
        picture = vml_frame("image1.png", f"r{n}", f"width:{width}pt;height:{height}pt{turn}")
        # Turned in the room of its upright frame, it reaches 36 pt above that.
        body += (labelled_case(n, f"VML, in line, {said}", space=spacing(after=36),
                               page_break_before=n == 5)
                 + para(run(f"C{n:02d} the line above") + line_break_run()
                        + run("Before the picture ") + picture + run(" after it.")
                        + line_break_run() + run(f"C{n:02d} the line below it"))
                 + para(run(f"C{n:02d} the paragraph below"), space=spacing(after=36)))
    suffix = "" if mode == 15 else f"-{mode}"
    return Doc(
        f"E-vml-picture-turned{suffix}",
        "What room Word gives a turned VML picture of 144 x 72 pt (rotation:90 and rotation:30 "
        "in the style of a v:shape), that of its turned or of its upright frame: floating with "
        "text around it (w10:wrap square), 72 pt from the margin and 40 pt below its paragraph, "
        f"and in a line of text, each beside one not turned; compatibility mode {mode}",
        body + para(run("End of the document.")),
        mode=mode,
        run_default_fonts=LIBERATION_FONTS,
        media=(PATTERN_PICTURE,),
        last_section=section(size=LETTER),
    )


# Package parts.


def xml_part(root: str) -> bytes:
    return ('<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n' + root).encode()


def styles_xml(doc: Doc) -> str:
    hidden = '<w:uiPriority w:val="99"/><w:semiHidden/><w:unhideWhenUsed/>'
    run_defaults = ""
    if doc.run_defaults:
        # Other properties follow w:rFonts, as the order of CT_RPr asks.
        run_defaults = (
            "<w:rPrDefault><w:rPr>"
            f"<w:rFonts {doc.run_default_fonts}/>{doc.run_defaults_extra}"
            f'<w:sz w:val="{half_points(doc.run_default_size)}"/>'
            f'<w:szCs w:val="{half_points(doc.run_default_size)}"/>'
            f'<w:lang w:val="en-US" w:eastAsia="{doc.default_east_asian_lang}" w:bidi="ar-SA"/>'
            "</w:rPr></w:rPrDefault>"
        )
    normal_default = ' w:default="1"' if doc.normal_default else ""
    return (
        f'<w:styles xmlns:w="{W_NS}">'
        "<w:docDefaults>"
        f"{run_defaults}"
        f"<w:pPrDefault><w:pPr><w:widowControl/>{doc.paragraph_defaults_list}"
        '<w:spacing w:after="0" w:line="240" w:lineRule="auto"/>'
        f"{doc.paragraph_defaults_extra}</w:pPr></w:pPrDefault>"
        "</w:docDefaults>"
        f"{doc.styles_before_normal}"
        f'<w:style w:type="paragraph"{normal_default} w:styleId="Normal">'
        f'<w:name w:val="Normal"/><w:qFormat/>{doc.normal_props}</w:style>'
        '<w:style w:type="character" w:default="1" w:styleId="DefaultParagraphFont">'
        '<w:name w:val="Default Paragraph Font"/><w:uiPriority w:val="1"/>'
        "<w:semiHidden/><w:unhideWhenUsed/></w:style>"
        '<w:style w:type="table" w:default="1" w:styleId="TableNormal">'
        f'<w:name w:val="Normal Table"/>{hidden}<w:tblPr>'
        '<w:tblInd w:w="0" w:type="dxa"/><w:tblCellMar>'
        '<w:top w:w="0" w:type="dxa"/><w:left w:w="108" w:type="dxa"/>'
        '<w:bottom w:w="0" w:type="dxa"/><w:right w:w="108" w:type="dxa"/>'
        "</w:tblCellMar></w:tblPr></w:style>"
        '<w:style w:type="numbering" w:default="1" w:styleId="NoList">'
        f'<w:name w:val="No List"/>{hidden}</w:style>'
        f"{note_styles() if has_notes(doc) else ''}"
        f"{doc.styles}"
        "</w:styles>"
    )


def note_styles() -> str:
    """The built-in styles Word adds with a document's first note: the note text, 10 pt in
    single lines without space after, and the reference mark, superscript."""
    hidden = '<w:uiPriority w:val="99"/><w:semiHidden/><w:unhideWhenUsed/>'
    return "".join(
        f'<w:style w:type="paragraph" w:styleId="{kind.capitalize()}Text">'
        f'<w:name w:val="{kind} text"/><w:basedOn w:val="Normal"/>{hidden}'
        '<w:pPr><w:spacing w:after="0" w:line="240" w:lineRule="auto"/></w:pPr>'
        '<w:rPr><w:sz w:val="20"/><w:szCs w:val="20"/></w:rPr></w:style>'
        f'<w:style w:type="character" w:styleId="{kind.capitalize()}Reference">'
        f'<w:name w:val="{kind} reference"/><w:basedOn w:val="DefaultParagraphFont"/>{hidden}'
        '<w:rPr><w:vertAlign w:val="superscript"/></w:rPr></w:style>'
        for kind in NOTE_KINDS
    )


A_NS = "http://schemas.openxmlformats.org/drawingml/2006/main"


def theme_xml(overrides: tuple[tuple[str, str], ...] = (),
              scripts: tuple[tuple[str, str], ...] = (), font: str = "",
              latin_fonts: tuple[str, str] | None = None) -> str:
    """A theme of this repository: the colours and fonts of THEME_COLORS and THEME_FONTS,
    but for the RGB colours of overrides, the fonts of scripts (Doc.theme_scripts) after
    them in each collection, as CT_FontCollection orders them, and, when font is given,
    that font in every Latin and complex script slot, or latin_fonts in the Latin slots of the
    major and the minor collection, and the smallest format scheme the schema allows (three
    styles in each list)."""
    latin_of = dict(zip(("major", "minor"), latin_fonts or ())) or THEME_FONTS
    scheme = dict(THEME_COLORS)
    scheme.update((name, f'<a:srgbClr val="{rgb}"/>') for name, rgb in overrides)
    colors = "".join(f"<a:{name}>{color}</a:{name}>" for name, color in scheme.items())
    supplemental = "".join(f'<a:font script="{script}" typeface="{attr(typeface)}"/>'
                           for script, typeface in scripts)

    def collection(kind: str) -> str:
        latin = attr(font or latin_of[kind])
        return (
            f'<a:{kind}Font><a:latin typeface="{latin}"/><a:ea typeface="{THEME_FONTS["ea"]}"/>'
            f'<a:cs typeface="{attr(font or THEME_FONTS["cs"])}"/>{supplemental}</a:{kind}Font>'
        )

    fill = '<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>'
    line = f'<a:ln w="6350">{fill}</a:ln>'
    effect = "<a:effectStyle><a:effectLst/></a:effectStyle>"
    fmt = (
        '<a:fmtScheme name="Officewright">'
        f"<a:fillStyleLst>{fill * 3}</a:fillStyleLst>"
        f"<a:lnStyleLst>{line * 3}</a:lnStyleLst>"
        f"<a:effectStyleLst>{effect * 3}</a:effectStyleLst>"
        f"<a:bgFillStyleLst>{fill * 3}</a:bgFillStyleLst>"
        "</a:fmtScheme>"
    )
    return (
        f'<a:theme xmlns:a="{A_NS}" name="Officewright">'
        f'<a:themeElements><a:clrScheme name="Officewright">{colors}</a:clrScheme>'
        f'<a:fontScheme name="Officewright">{collection("major")}{collection("minor")}'
        f"</a:fontScheme>{fmt}</a:themeElements></a:theme>"
    )


def compat_setting(name: str, value: int) -> str:
    return f'<w:compatSetting w:name="{name}" w:uri="{WORD_URI}" w:val="{value}"/>'


# The colour mapping Word writes, in its order: each theme colour stands for itself.
IDENTITY_MAPPING = (
    ("bg1", "light1"),
    ("t1", "dark1"),
    ("bg2", "light2"),
    ("t2", "dark2"),
    ("accent1", "accent1"),
    ("accent2", "accent2"),
    ("accent3", "accent3"),
    ("accent4", "accent4"),
    ("accent5", "accent5"),
    ("accent6", "accent6"),
    ("hyperlink", "hyperlink"),
    ("followedHyperlink", "followedHyperlink"),
)


# The settings Word writes into a new document in mode 15 ([MS-DOCX] 2.3.1 to 2.3.4), each
# with the value 1.
MODE_15_SETTINGS = (
    "overrideTableStyleFontSizeAndJustification",
    "enableOpenTypeFeatures",
    "doNotFlipMirrorIndents",
    "differentiateMultirowTableHeaders",
)


def settings_xml(doc: Doc) -> str:
    flags = "".join(f"<w:{flag}/>" for flag in doc.compat_flags)
    mapping = ""
    if doc.theme:
        entries = dict(IDENTITY_MAPPING)
        values = {value for _, value in IDENTITY_MAPPING}
        for name, value in doc.color_mapping:
            if name not in entries:
                raise ValueError(f"{doc.name}: w:clrSchemeMapping has no attribute {name}")
            # The values of IDENTITY_MAPPING are those of ST_WmlColorSchemeIndex.
            if value not in values:
                raise ValueError(f"{doc.name}: {value} is not a theme colour to map {name} to")
        entries.update(doc.color_mapping)
        attributes = " ".join(f'w:{name}="{value}"' for name, value in entries.items())
        mapping = f"<w:clrSchemeMapping {attributes}/>"
    settings = ""
    if doc.mode != 12:
        settings = compat_setting("compatibilityMode", doc.mode)
    values = dict(doc.compat_values)
    for name in values:
        if name not in MODE_15_SETTINGS or (doc.mode != 15 and not doc.settings_in_any_mode):
            raise ValueError(f"{doc.name}: {name} is not a setting Word writes in this mode")
    for name in MODE_15_SETTINGS:
        # Mode 15 writes each setting as Word does unless a value is given; a document that
        # writes settings in another mode, as another application might, only those given.
        value = values.get(name, 1) if doc.mode == 15 else values.get(name)
        if value is not None:
            settings += compat_setting(name, value)
    settings = doc.compat_settings_written or settings
    latin, east_asia, bidi = (attr(tag) for tag in doc.theme_font_lang)
    return (
        f'<w:settings xmlns:w="{W_NS}">'
        '<w:zoom w:percent="100"/>'
        # Fonts embedded whole: without w:saveSubsetFonts, which would let Word keep only the
        # characters the document uses when it saves the document again.
        + ("<w:embedTrueTypeFonts/>" if doc.embedded_fonts else "")
        + ("<w:mirrorMargins/>" if doc.mirror_margins else "")
        + '<w:defaultTabStop w:val="720"/>'
        + ("<w:evenAndOddHeaders/>" if doc.even_and_odd_headers else "")
        + f'<w:characterSpacingControl w:val="{doc.character_spacing}"/>'
        f"{note_settings(doc)}"
        f"<w:compat>{flags}{settings}</w:compat>"
        # The languages and number format are set, so that a re-saved copy that names the
        # language or locale of the machine Word ran on stands out (corpus-import.py).
        f'<w:themeFontLang w:val="{latin}" w:eastAsia="{east_asia}" w:bidi="{bidi}"/>'
        f"{mapping}"
        '<w:decimalSymbol w:val="."/>'
        '<w:listSeparator w:val=","/>'
        "</w:settings>"
    )


def font_table_xml(fonts: list[str], embedded: tuple[EmbeddedFont, ...] = (),
                   described: tuple[tuple[str, str | None], ...] = ()) -> str:
    """The font table: one w:font per font. The symbol font has the symbol character set
    (w:charset 02), as Word writes it for Symbol and Wingdings; the nth embedded font names
    its part through the relationship rIdn of word/_rels/fontTable.xml.rels, which parts()
    writes, and gives its w:fontKey, the faces of a font in the order of CT_Font. described is
    Doc.font_entries."""
    entries_of = dict(described)
    if len(entries_of) != len(described) or not entries_of.keys() <= set(fonts):
        raise ValueError("a font described twice, or one the document does not name")
    fonts = [f for f in fonts if entries_of.get(f, "") is not None]
    for font in embedded:
        if font.name not in fonts:
            raise ValueError(f"the embedded font {font.name} is not one the document names")

    def entry(f: str) -> str:
        children = entries_of.get(f) or (
            '<w:charset w:val="02"/>' if f == SYMBOL_FONT else "")
        faces = sorted(enumerate(embedded, 1), key=lambda e: list(FONT_FACES).index(e[1].face))
        for n, font in faces:
            if font.name == f:
                children += f'<w:{font.face} r:id="rId{n}" w:fontKey="{font.key}"/>'
        return f'<w:font w:name="{attr(f)}">{children}</w:font>' if children else (
            f'<w:font w:name="{attr(f)}"/>')

    entries = "".join(entry(f) for f in fonts)
    r = f' xmlns:r="{R_NS}"' if embedded else ""
    return f'<w:fonts xmlns:w="{W_NS}"{r}>{entries}</w:fonts>'


def core_xml(doc: Doc) -> str:
    return (
        '<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/'
        'metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" '
        'xmlns:dcterms="http://purl.org/dc/terms/" '
        'xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">'
        f"<dc:title>{escape(doc.name)}</dc:title>"
        f"<dc:description>{escape(doc.purpose)}</dc:description>"
        "<dc:creator>Officewright</dc:creator>"
        "<cp:lastModifiedBy>Officewright</cp:lastModifiedBy>"
        '<dcterms:created xsi:type="dcterms:W3CDTF">2026-10-12T00:00:00Z</dcterms:created>'
        '<dcterms:modified xsi:type="dcterms:W3CDTF">2026-10-12T00:00:00Z</dcterms:modified>'
        "</cp:coreProperties>"
    )


def relationships(rels: list[tuple[str, ...]]) -> str:
    """(type, target) numbered rId1, rId2 ..., or (type, target, id)."""
    entries = "".join(
        f'<Relationship Id="{rel[2] if len(rel) > 2 else f"rId{i}"}" Type="{REL}/{rel[0]}"'
        f' Target="{rel[1]}"/>'
        for i, rel in enumerate(rels, 1)
    )
    ns = "http://schemas.openxmlformats.org/package/2006/relationships"
    return f'<Relationships xmlns="{ns}">{entries}</Relationships>'


def picture_ids(xml: str) -> list[str]:
    """The relationship ids by which a part's markup names its pictures (a DrawingML
    a:blip's r:embed, the r:id of a VML v:imagedata or v:fill), each once, in the order of
    first use."""
    return list(dict.fromkeys(re.findall(
        r'<(?:a:blip|v:imagedata|v:fill)\s[^>]*?\br:(?:embed|id)="([^"]+)"', xml)))


def part_rels(doc: Doc, name: str, xml: str) -> list[tuple[str, str, str]]:
    """The image relationships of the part word/<name>: one to each picture of doc.media that
    its markup names, in the order of doc.media, under the id media_id() gives it. A
    relationship's id is unique in its part, and its target is relative to word/, where the
    part is (ECMA-376 Part 2, §9.3; Part 1, §17.10 for headers and footers, §17.11 for
    notes)."""
    known = {media_id(picture): picture for picture, _ in doc.media}
    used = picture_ids(xml)
    for rel_id in used:
        if rel_id not in known:
            raise ValueError(f"{doc.name}: word/{name} names a picture {rel_id} the document "
                             "does not have")
    return [("image", f"media/{known[rel_id]}", rel_id) for rel_id in known if rel_id in used]


def parts(doc: Doc) -> list[tuple[str, bytes]]:
    """The package parts of a document, in the order they are stored."""
    document = (
        f"<w:document {namespaces(doc.body)}>"
        f"<w:body>{doc.body}{doc.last_section or sect_pr()}</w:body></w:document>"
    )
    numbering = None
    if doc.numbering:
        numbering = f'<w:numbering xmlns:w="{W_NS}">{doc.numbering}</w:numbering>'
    notes = []
    if has_notes(doc):
        notes = [(f"{kind}s.xml", notes_xml(doc, kind)) for kind in NOTE_KINDS]

    used = (document + styles_xml(doc) + (numbering or "") + "".join(x for _, x in doc.headers)
            + "".join(x for _, x in notes))
    # The fonts every w:rFonts names, directly or through a theme attribute.
    fonts = set()
    for attributes in re.findall(r"<w:rFonts ([^>]*)/>", used):
        fonts.update(re.findall(r'w:(?:ascii|hAnsi|eastAsia|cs)="([^"]+)"', attributes))
        # CT_Fonts spells the complex script one w:cstheme.
        for value in re.findall(r'w:(?:asciiTheme|hAnsiTheme|eastAsiaTheme|cstheme)="([^"]+)"',
                                attributes):
            # A slot the theme gives no font names none.
            if THEME_FONTS[THEME_SLOTS[value]]:
                fonts.add(THEME_FONTS[THEME_SLOTS[value]])
    fonts = sorted(fonts)

    word_rels = [
        ("styles", "styles.xml"),
        ("settings", "settings.xml"),
        ("fontTable", "fontTable.xml"),
    ]
    overrides = [
        ("/word/document.xml", f"{CT_W}.document.main+xml"),
        ("/word/styles.xml", f"{CT_W}.styles+xml"),
        ("/word/settings.xml", f"{CT_W}.settings+xml"),
        ("/word/fontTable.xml", f"{CT_W}.fontTable+xml"),
        ("/docProps/core.xml", "application/vnd.openxmlformats-package.core-properties+xml"),
    ]
    if numbering:
        word_rels.append(("numbering", "numbering.xml"))
        overrides.append(("/word/numbering.xml", f"{CT_W}.numbering+xml"))
    for name, _ in doc.headers:
        kind = "header" if name.startswith("header") else "footer"
        word_rels.append((kind, name, part_id(name)))
        overrides.append((f"/word/{name}", f"{CT_W}.{kind}+xml"))
    word_rels += part_rels(doc, "document.xml", document)
    if doc.theme:
        word_rels.append(("theme", "theme/theme1.xml"))
        overrides.append(
            ("/word/theme/theme1.xml", "application/vnd.openxmlformats-officedocument.theme+xml")
        )
    for name, _ in notes:
        kind = name.removesuffix(".xml")
        word_rels.append((kind, name))
        overrides.append((f"/word/{name}", f"{CT_W}.{kind}+xml"))
    content_types = (
        '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.'
        'relationships+xml"/>'
        '<Default Extension="xml" ContentType="application/xml"/>'
        + "".join(f'<Default Extension="{ext}" ContentType="{MEDIA_TYPES[ext]}"/>'
                  for ext in dict.fromkeys(name.rsplit(".", 1)[1] for name, _ in doc.media))
        + (f'<Default Extension="odttf" ContentType="{OBFUSCATED_FONT}"/>'
           if doc.embedded_fonts else "")
        + "".join(f'<Override PartName="{p}" ContentType="{t}"/>' for p, t in overrides)
        + "</Types>"
    )
    root_rels = (
        '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
        f'<Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/>'
        '<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/'
        'relationships/metadata/core-properties" Target="docProps/core.xml"/>'
        "</Relationships>"
    )
    result = [
        ("[Content_Types].xml", xml_part(content_types)),
        ("_rels/.rels", xml_part(root_rels)),
        ("docProps/core.xml", xml_part(core_xml(doc))),
        ("word/document.xml", xml_part(document)),
        ("word/styles.xml", xml_part(styles_xml(doc))),
        ("word/settings.xml", xml_part(settings_xml(doc))),
        ("word/fontTable.xml", xml_part(font_table_xml(fonts, doc.embedded_fonts,
                                                       doc.font_entries))),
    ]
    if numbering:
        result.append(("word/numbering.xml", xml_part(numbering)))
    if doc.theme:
        theme = theme_xml(doc.theme_overrides, doc.theme_scripts, doc.theme_font,
                          doc.theme_latin_fonts)
        result.append(("word/theme/theme1.xml", xml_part(theme)))
    for name, root in doc.headers:
        result.append((f"word/{name}", xml_part(root)))
    for name, root in notes:
        result.append((f"word/{name}", xml_part(root)))
    result.append(("word/_rels/document.xml.rels", xml_part(relationships(word_rels))))
    # The headers, footers and notes that hold pictures, each with a relationships part of
    # its own; the others have none.
    for name, root in [*doc.headers, *notes]:
        rels = part_rels(doc, name, root)
        if rels:
            result.append((f"word/_rels/{name}.rels", xml_part(relationships(rels))))
    if doc.embedded_fonts:
        font_rels = [("font", font_part(n)) for n in range(1, len(doc.embedded_fonts) + 1)]
        result.append(("word/_rels/fontTable.xml.rels", xml_part(relationships(font_rels))))
    xml_parts = list(result)
    result += [(f"word/media/{name}", data) for name, data in doc.media]
    result += [(f"word/{font_part(n)}", obfuscated(font.data(), font.key))
               for n, font in enumerate(doc.embedded_fonts, 1)]
    for name, data in xml_parts:
        try:
            # The separator has the parser resolve namespaces, and so refuse unknown prefixes.
            expat.ParserCreate(namespace_separator=" ").Parse(data, True)
        except Exception as error:  # any parse failure is a bug in this script
            raise ValueError(f"{doc.name}: {name} is not well-formed XML: {error}") from error
    return result


def package(doc: Doc) -> bytes:
    out = BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_STORED) as archive:
        for name, data in parts(doc):
            info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            info.create_system = 0
            info.external_attr = 0
            archive.writestr(info, data, zipfile.ZIP_STORED)
    return out.getvalue()


def stored_parts(path: Path) -> list[tuple[str, bytes]]:
    with zipfile.ZipFile(path) as archive:
        return [(info.filename, archive.read(info)) for info in archive.infolist()]


def sources_row(doc: Doc) -> str:
    # A font the document embeds keeps its own license: the row names its file and SHA-256.
    fonts = "".join(
        f", but the font it embeds, {font.name} {FONT_FACES[font.face]} ({font.path}, "
        f"SHA-256 {hashlib.sha256(font.data()).hexdigest()}): {font.license}"
        for font in doc.embedded_fonts
    )
    return (
        f"| word-rules/{doc.name}.docx | Written by scripts/make-rule-docs.py "
        f"| BUSL-1.1 (this repository){fonts} | {doc.purpose} |"
    )


def check(docs: list[Doc]) -> list[str]:
    """What differs between the committed documents and the ones this script writes."""
    problems = []
    expected = {f"{doc.name}.docx": doc for doc in docs}
    present = {p.name for p in OUT_DIR.glob("*")} if OUT_DIR.is_dir() else set()
    for name in sorted(present - set(expected)):
        problems.append(f"tests/corpus/word-rules/{name} is not written by this script")
    lines = SOURCES.read_text(encoding="utf-8").splitlines()
    # The lines of each document name, as the first cell of a table row names it, in any
    # spelling of the cell: the rows --list prints are found, and so are rows in another form.
    named: dict[str, list[int]] = {}
    for number, line in enumerate(lines):
        cells = line.lstrip().split("|")
        if not line.lstrip().startswith("|") or len(cells) < 2:
            continue
        cell = cells[1].strip().strip("`").strip().removeprefix("tests/corpus/")
        if cell.startswith("word-rules/"):
            named.setdefault(cell.removeprefix("word-rules/"), []).append(number)
    rows = sorted(number for numbers in named.values() for number in numbers)
    # The rows are table rows: one block of table lines, right under the table's header.
    if rows and not all(
        line.startswith("|") for line in lines[rows[0] - 1 : rows[-1] + 1]
    ):
        problems.append(
            "the word-rules rows of tests/corpus/SOURCES.md are not one block of its table"
        )
    for name, doc in expected.items():
        path = OUT_DIR / name
        if name not in present:
            problems.append(f"tests/corpus/word-rules/{name} is missing")
        elif path.read_bytes() != package(doc):
            # The bytes are what Word renders and corpus-import.py checks by SHA-256.
            committed = f"tests/corpus/word-rules/{name}"
            if stored_parts(path) != parts(doc):
                problems.append(f"{committed} differs from what this script writes")
            else:
                problems.append(f"{committed} has the parts this script writes in other ZIP bytes")
        if name not in named:
            problems.append(f"tests/corpus/SOURCES.md has no row for word-rules/{name}")
        for number in named.get(name, []):
            if lines[number] != sources_row(doc):
                problems.append(
                    f"line {number + 1} of tests/corpus/SOURCES.md, a row of word-rules/{name}, "
                    "is not the one --list prints"
                )
    for name, numbers in named.items():
        where = ("line " if len(numbers) == 1 else "lines ") + ", ".join(
            str(number + 1) for number in numbers
        )
        if len(numbers) > 1:
            problems.append(
                f"tests/corpus/SOURCES.md lists word-rules/{name} {len(numbers)} times ({where})"
            )
        if name not in expected:
            problems.append(
                f"tests/corpus/SOURCES.md has a row for word-rules/{name}, which this script "
                f"does not write ({where})"
            )
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="compare instead of writing")
    mode.add_argument("--list", action="store_true", help="print the SOURCES.md rows")
    args = parser.parse_args()
    docs = documents()
    if args.list:
        for doc in docs:
            print(sources_row(doc))
        return 0
    if args.check:
        problems = check(docs)
        for problem in problems:
            print(f"make-rule-docs.py: {problem}", file=sys.stderr)
        if problems:
            print(
                "make-rule-docs.py: run scripts/make-rule-docs.py and commit the result",
                file=sys.stderr,
            )
            return 1
        print(f"make-rule-docs.py: {len(docs)} documents are up to date")
        return 0
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    for doc in docs:
        (OUT_DIR / f"{doc.name}.docx").write_bytes(package(doc))
    print(f"make-rule-docs.py: wrote {len(docs)} documents to {OUT_DIR.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
