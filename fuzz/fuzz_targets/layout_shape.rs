//! Builds a paragraph from the input and itemizes and shapes it with the test fonts of
//! tests/fonts, as the layout does: the first bytes describe up to four run styles (fonts,
//! among them missing ones and the symbol fonts Symbol and Wingdings; bold, italic,
//! capitals, small capitals, complex script, right to left, the East Asian hint, kerning;
//! size), the rest are pieces of text, floating pictures and text boxes (anchored to any
//! reference, by any offset or alignment, behind or in front, in any place of the stack,
//! not wrapped or wrapped in any way on any side, with distances and with effects that may
//! be negative; a box holds a paragraph of the piece's text, with insets and an anchor down
//! the box the piece gives), symbols, check boxes, on or off, of their text's size or their own,
//! the starts and ends of links (to a URI or a bookmark) and
//! bookmarks, named by the piece's text, floating tables (up to four, before the paragraph
//! in the body and the header, placed as the pictures are), shapes (a line across the frame
//! either way, or a filled rectangle with a bevel and an outline, in any dashes), tabs,
//! soft hyphens, and page and column breaks in those styles. The paragraph must keep what
//! the layout relies on (`check_paragraph`), and break into lines that hold its text in
//! order, in a column, with
//! a line spacing, an alignment, a hanging indent and tab stops the first bytes give too,
//! and a list label when they say so (`check_lines`), in a compatibility mode they give.
//! Up to four copies of it, kept with
//! the next, kept together, with or without widow control and a page break before as the
//! first bytes say, are then laid out on pages of a height they give, the last of them in a
//! second section of a start the first bytes give when they say so, each section in up to 45
//! columns, equal or of their own widths, and the second between other margins when they say
//! so too, with every line on exactly one page, inside its column down the page and laid out
//! for its width (`check_pages`); those of
//! the first section as the rows of a table, the first a header row, and with the paragraph as their header and the page
//! fields as their footer, in a number format, with a title page and even pages of their
//! own, when the first bytes say so.
#![no_main]

use std::path::Path;
use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use officewright_core::PageSize;
use officewright_core::{Color, Pt};
use officewright_font::{FontBook, FontOrigin};
use officewright_layout::fuzzing::{check_lines, check_pages, check_paragraph};
use officewright_layout::ir::{
    Alignment, AnchorHorizontalAlign, AnchorVerticalAlign, AnchoredObject, Bevel, Block, Border,
    BorderSide, Cell, Column, Columns, CompatMode, Document, DocumentSettings, Field, FieldCase,
    FieldKind, FontHint, HeaderFooterSet, HorizontalAnchor, HorizontalPlacement,
    HorizontalReference, ImageData, ImageFormat, ImageId, Indent, Inline, Insets, Level,
    LevelAlignment, LevelTextPart, LineDash, LineSpacing, LinkTarget, ListDefinition, ListInstance,
    ListItem, Margins, NumberFormat, ObjectContent, PageSetup, Paragraph, ParagraphProps, Picture,
    PositionTab, PositionTabAlignment, PositionTabBase, Row, RowHeight, RunFonts, RunStyle,
    RunStyleId, Section, SectionStart, Shape, ShapeGeometry, ShapeLine, Size, Spacing, Suffix,
    TabKind, TabStop, Table, TableBorders, TablePosition, TableProps, TextBox, TextBoxAnchor,
    TextBoxFit, VerticalAnchor, VerticalPlacement, VerticalReference, Wrap, WrapSide,
};

const FAMILIES: [&str; 8] = [
    "Calibri",
    "Times New Roman",
    "Courier New",
    "Noto Sans",
    "Symbol",
    "Wingdings",
    "No Such Font",
    "",
];

/// Where on a page the first 7 of `bytes` put a floating object or table: the references it
/// is positioned from, and an offset or, as bits 0 and 1 of byte 6 say, an alignment.
fn place(bytes: &[u8]) -> (HorizontalAnchor, VerticalAnchor) {
    let byte = |index: usize| bytes.get(index).copied().unwrap_or(0);
    let offset = |index: usize| f64::from(i16::from_le_bytes([byte(index), byte(index + 1)])) / 4.0;
    let across = [
        HorizontalReference::Character,
        HorizontalReference::Column,
        HorizontalReference::InsideMargin,
        HorizontalReference::LeftMargin,
        HorizontalReference::Margin,
        HorizontalReference::OutsideMargin,
        HorizontalReference::Page,
        HorizontalReference::RightMargin,
    ][usize::from(byte(0)) % 8];
    let down = [
        VerticalReference::BottomMargin,
        VerticalReference::InsideMargin,
        VerticalReference::Line,
        VerticalReference::Margin,
        VerticalReference::OutsideMargin,
        VerticalReference::Page,
        VerticalReference::Paragraph,
        VerticalReference::TopMargin,
    ][usize::from(byte(1)) % 8];
    let horizontal = if byte(6) & 1 != 0 {
        HorizontalPlacement::Align(
            [
                AnchorHorizontalAlign::Left,
                AnchorHorizontalAlign::Center,
                AnchorHorizontalAlign::Right,
                AnchorHorizontalAlign::Inside,
                AnchorHorizontalAlign::Outside,
            ][usize::from(byte(2)) % 5],
        )
    } else {
        HorizontalPlacement::Offset(Pt(offset(2)))
    };
    let vertical = if byte(6) & 2 != 0 {
        VerticalPlacement::Align(
            [
                AnchorVerticalAlign::Top,
                AnchorVerticalAlign::Center,
                AnchorVerticalAlign::Bottom,
                AnchorVerticalAlign::Inside,
                AnchorVerticalAlign::Outside,
            ][usize::from(byte(4)) % 5],
        )
    } else {
        VerticalPlacement::Offset(Pt(offset(4)))
    };
    (
        HorizontalAnchor::default()
            .with_relative_to(across)
            .with_placement(horizontal),
        VerticalAnchor::default()
            .with_relative_to(down)
            .with_placement(vertical),
    )
}

/// A floating table of a paragraph in `style` in each cell, whose place `bytes` give, and
/// its width, the least height of its rows, their number and that of its columns, whether
/// the first is a header row, and the distances from the text; the paragraph's text, of up
/// to 64 bytes, follows them.
fn floating_table(bytes: &[u8], style: RunStyleId) -> Table {
    let byte = |index: usize| bytes.get(index).copied().unwrap_or(0);
    let (horizontal, vertical) = place(bytes);
    let distance = |index: usize| Pt(f64::from(byte(index)) / 4.0);
    let position = TablePosition::default()
        .with_horizontal(horizontal)
        .with_vertical(vertical)
        .with_distances(
            Insets::default()
                .with_left(distance(10))
                .with_top(distance(11))
                .with_right(distance(10))
                .with_bottom(distance(11)),
        );
    // Every cell holds the text, up to 64 times: a long one would take seconds an input.
    let end = bytes.len().min(12 + 64);
    let text = String::from_utf8_lossy(bytes.get(12..end).unwrap_or_default());
    let cell = Cell::default().with_blocks([Paragraph::new(style)
        .with_inlines([Inline::text(text, style)])
        .into()]);
    let columns = 1 + usize::from(byte(9) >> 5 & 1);
    let rows = (0..1 + byte(9) % 32).map(|row| {
        Row::default()
            .with_header(row == 0 && byte(9) & 64 != 0)
            .with_height(RowHeight::AtLeast(Pt(f64::from(byte(8)))))
            .with_cells(vec![cell.clone(); columns])
    });
    Table::default()
        .with_grid(vec![Pt(f64::from(byte(7)) * 2.0); columns])
        .with_props(TableProps::default().with_position(Some(position)))
        .with_rows(rows.collect::<Vec<_>>())
}

/// A floating picture of `image`, or a text box of a paragraph in `style`, whose place,
/// size, layer and wrapping `bytes` give, for a picture how it is turned, and for a box its
/// insets, its anchor and its text.
/// An object text wraps around takes 9 bytes more, after its first 12: the wrapping and its
/// side, the distances, and the effects, from -64 to 63.5 pt, at the left, top, right and
/// bottom; a box's text follows them.
fn floating(image: ImageId, bytes: &[u8], style: RunStyleId) -> Inline {
    let byte = |index: usize| bytes.get(index).copied().unwrap_or(0);
    let (horizontal, vertical) = place(bytes);
    let wraps = byte(6) & 4 != 0;
    let wrap = if wraps {
        [Wrap::Square, Wrap::Tight, Wrap::Through, Wrap::TopAndBottom][usize::from(byte(12)) % 4]
    } else {
        Wrap::None
    };
    let side = [
        WrapSide::BothSides,
        WrapSide::Left,
        WrapSide::Right,
        WrapSide::Largest,
    ][usize::from(byte(12) >> 2) % 4];
    let sides = |at: usize, length: &dyn Fn(u8) -> f64| {
        Insets::default()
            .with_left(Pt(length(byte(at))))
            .with_top(Pt(length(byte(at + 1))))
            .with_right(Pt(length(byte(at + 2))))
            .with_bottom(Pt(length(byte(at + 3))))
    };
    let (distances, effects) = if wraps {
        let distance = |byte: u8| f64::from(byte) / 4.0;
        let effect = |byte: u8| f64::from(i8::from_le_bytes([byte])) / 2.0;
        (sides(13, &distance), sides(17, &effect))
    } else {
        (Insets::default(), Insets::default())
    };
    let content = if byte(6) & 16 != 0 {
        let from = if wraps { 21 } else { 12 };
        let text = String::from_utf8_lossy(bytes.get(from..).unwrap_or_default());
        let inset = |index: usize| Pt(f64::from(byte(index)) / 4.0);
        ObjectContent::text_box(
            TextBox::new()
                .with_blocks([Paragraph::new(style)
                    .with_inlines([Inline::text(text, style)])
                    .into()])
                .with_insets(
                    Insets::default()
                        .with_left(inset(10))
                        .with_top(inset(11))
                        .with_right(inset(10))
                        .with_bottom(inset(11)),
                )
                .with_anchor(
                    [
                        TextBoxAnchor::Top,
                        TextBoxAnchor::Center,
                        TextBoxAnchor::Bottom,
                    ][usize::from(byte(6) >> 5) % 3],
                )
                .with_fit(
                    [TextBoxFit::Cut, TextBoxFit::ToText, TextBoxFit::RunsOn]
                        [usize::from(byte(10)) % 3],
                ),
        )
    } else if byte(6) & 32 != 0 {
        // A line across the frame, or a filled rectangle with a bevel and an outline.
        let line = ShapeLine::default()
            .with_width(Pt(f64::from(byte(10)) / 8.0))
            .with_dash(
                [
                    LineDash::Solid,
                    LineDash::Dot,
                    LineDash::Dash,
                    LineDash::LongDashDotDot,
                    LineDash::SystemDashDot,
                ][usize::from(byte(11)) % 5],
            );
        let geometry = [
            ShapeGeometry::Rectangle,
            ShapeGeometry::LineDown,
            ShapeGeometry::LineUp,
        ][usize::from(byte(6) >> 6) % 3];
        ObjectContent::Shape(
            Shape::new(geometry)
                .with_fill(Some(Color::BLACK))
                .with_bevel(Some(
                    Bevel::default().with_width(Pt(f64::from(byte(11) >> 4) / 4.0)),
                ))
                .with_line(Some(line)),
        )
    } else {
        // Turned by up to a turn and a little more, by a quarter at 60 and 180.
        ObjectContent::Picture(Picture::new(image).with_rotation(f64::from(byte(10)) * 1.5))
    };
    Inline::anchored(
        AnchoredObject::new(
            content,
            Size::new(Pt(f64::from(byte(7))), Pt(f64::from(byte(8)))),
            horizontal,
            vertical,
        )
        .with_behind_text(byte(6) & 8 != 0)
        .with_z_order(u32::from(byte(9)))
        .with_wrap(wrap)
        .with_wrap_side(side)
        .with_distances(distances)
        .with_effect_extent(effects),
    )
}

fn book() -> &'static FontBook {
    static BOOK: OnceLock<FontBook> = OnceLock::new();
    BOOK.get_or_init(|| {
        // In memory, so that loading a face does not read its file again on every run.
        let mut book = FontBook::new();
        let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fonts");
        for family in ["carlito", "liberation", "noto"] {
            let Ok(entries) = std::fs::read_dir(fonts.join(family)) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let font = path
                    .extension()
                    .is_some_and(|extension| extension == "ttf" || extension == "otf");
                if let (true, Ok(data)) = (font, std::fs::read(&path)) {
                    let _ = book.add_bytes(data, FontOrigin::User);
                }
            }
        }
        book
    })
}

fn style(bytes: &[u8]) -> RunStyle {
    let byte = |i: usize| bytes.get(i).copied().unwrap_or(0);
    let family = |i: usize| FAMILIES[usize::from(byte(i)) % FAMILIES.len()];
    let fonts = RunFonts::default()
        .with_ascii(family(0))
        .with_high_ansi(family(0))
        .with_east_asia(family(1))
        .with_complex_script(family(1))
        .with_hint(if byte(2) & 1 == 1 {
            FontHint::EastAsia
        } else {
            FontHint::Default
        });
    let flags = byte(2);
    RunStyle::default()
        .with_fonts(fonts)
        .with_bold(flags & 2 != 0)
        .with_italic(flags & 4 != 0)
        .with_caps(flags & 8 != 0)
        .with_small_caps(flags & 16 != 0)
        .with_complex_script(flags & 32 != 0)
        .with_rtl(flags & 64 != 0)
        .with_kern_min((flags & 128 != 0).then_some(Pt(1.0)))
        .with_size(Pt(1.0 + f64::from(byte(3) % 80)))
}

fuzz_target!(|data: &[u8]| {
    // Longer paragraphs find nothing shorter ones do not, and slow the fuzzer down.
    let data = data.get(..2048).unwrap_or(data);
    // Even-page headers in use when bit 5 of byte 12 says so, as the footer below has them.
    let even = data.get(12).is_some_and(|byte| byte & 32 != 0);
    // The compatibility mode from bits 1 and 2 of byte 11.
    let mode = [
        CompatMode::Word2003,
        CompatMode::Word2007,
        CompatMode::Word2010,
        CompatMode::Word2013,
    ][usize::from(data.get(11).copied().unwrap_or(0) >> 1 & 3)];
    let mut document = Document::new(
        DocumentSettings::default()
            .with_even_and_odd_headers(even)
            .with_compat_mode(mode),
    );
    let mut styles = Vec::new();
    for chunk in data.chunks(4).take(4) {
        styles.push(document.add_run_style(style(chunk)));
    }
    let Some(&first) = styles.first() else {
        return;
    };
    let rest = data.get(16..).unwrap_or_default();
    let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
    let mut inlines = Vec::new();
    let mut tables: Vec<Block> = Vec::new();
    for piece in rest.split(|&byte| byte == 0xFF) {
        let Some((&head, body)) = piece.split_first() else {
            continue;
        };
        let style = styles.get(usize::from(head & 3)).copied().unwrap_or(first);
        let text = String::from_utf8_lossy(body);
        // Up to four floating tables, which stand before the paragraph.
        if head & 0xCC == 0x44 && tables.len() < 4 {
            tables.push(floating_table(body, style).into());
            continue;
        }
        inlines.push(match head >> 2 & 3 {
            1 if head & 0x80 != 0 => floating(image, body, style),
            0 | 1 => Inline::text(text, style),
            2 if head & 0x80 != 0 => match head >> 4 & 3 {
                0 => Inline::link_start(LinkTarget::Uri(text.into_owned())),
                1 => Inline::link_start(LinkTarget::Bookmark(text.into_owned())),
                2 => Inline::link_end(),
                _ => Inline::bookmark(text),
            },
            2 => Inline::symbol(
                FAMILIES[usize::from(head >> 4) % FAMILIES.len()],
                u16::from(body.first().copied().unwrap_or(0)) | 0xF000,
                style,
            ),
            _ => match head >> 6 {
                0 if body.first().is_some_and(|byte| byte & 1 != 0) => {
                    let choice = body.first().copied().unwrap_or(0) >> 1;
                    let tab = PositionTab::default()
                        .with_alignment(match choice % 3 {
                            0 => PositionTabAlignment::Start,
                            1 => PositionTabAlignment::Center,
                            _ => PositionTabAlignment::End,
                        })
                        .with_base(match choice & 64 {
                            0 => PositionTabBase::Margins,
                            _ => PositionTabBase::Indents,
                        });
                    Inline::position_tab(tab, style)
                }
                // As large as its text, or up to 1984 pt and more than Word's limit.
                0 if body.first().is_some_and(|byte| byte & 2 != 0) => {
                    let choice = body.first().copied().unwrap_or(0) >> 2;
                    let size = body
                        .get(1)
                        .map(|&byte| f64::from(byte) * f64::from(byte) / 32.0);
                    Inline::check_box(choice & 1 != 0, size.map(Pt), style)
                }
                0 => Inline::tab(style),
                1 => Inline::soft_hyphen(style),
                2 => Inline::page_break(style),
                _ => Inline::column_break(style),
            },
        });
    }
    if let Err(problem) = check_paragraph(book(), &document, &inlines) {
        panic!("{problem}");
    }
    let byte = |i: usize| data.get(i).copied().unwrap_or(0);
    let alignment = match byte(4) % 5 {
        0 => Alignment::Start,
        1 => Alignment::Center,
        2 => Alignment::End,
        3 => Alignment::Both,
        _ => Alignment::Distribute,
    };
    let line = match byte(5) % 3 {
        0 => LineSpacing::Multiple(f64::from(byte(6)) / 64.0),
        1 => LineSpacing::Exact(Pt(f64::from(byte(6)) / 4.0)),
        _ => LineSpacing::AtLeast(Pt(f64::from(byte(6)) / 4.0)),
    };
    let kinds = [
        TabKind::Start,
        TabKind::Center,
        TabKind::End,
        TabKind::Decimal,
        TabKind::Bar,
    ];
    let tabs = (0..byte(7) % 4).map(|i| {
        TabStop::default()
            .with_position(Pt(f64::from(byte(8 + usize::from(i))) * 2.0))
            .with_kind(kinds[usize::from(byte(12) >> (2 * i)) % kinds.len()])
    });
    let props = ParagraphProps::default()
        .with_alignment(alignment)
        .with_spacing(Spacing::default().with_line(line))
        .with_indent(
            Indent::default()
                .with_start(Pt(f64::from(byte(9))))
                .with_first_line(Pt(-f64::from(byte(10)))),
        )
        .with_tabs(tabs)
        .with_word_wrap(byte(11) & 1 == 0);
    let paragraph = Paragraph::new(first)
        .with_props(props)
        .with_inlines(inlines);
    // A list item when bit 7 of byte 1 says so (its bits 0 to 2 choose a font). Its label
    // is the number of level 0, from a start and in a format the high bits of byte 0 give,
    // then the text of the first piece, which may be long or hold control characters;
    // aligned and followed as bits 3 to 6 of byte 1 say; in the second style. Its copies
    // count on, and the header's counts afresh.
    let paragraph = if byte(1) & 0x80 != 0 {
        let formats = [
            NumberFormat::Decimal,
            NumberFormat::UpperRoman,
            NumberFormat::LowerLetter,
            NumberFormat::Ordinal,
            NumberFormat::Chicago,
            NumberFormat::DecimalZero,
            NumberFormat::None,
            NumberFormat::Bullet,
            NumberFormat::Other("hebrew1".to_owned()),
        ];
        let high = byte(0) >> 3;
        let literal = rest
            .split(|&byte| byte == 0xFF)
            .next()
            .and_then(|piece| piece.get(1..))
            .map(|text| String::from_utf8_lossy(text).into_owned())
            .unwrap_or_default();
        let level = Level::default()
            .with_start(u32::from(high) * 37)
            .with_format(formats[usize::from(high) % formats.len()].clone())
            .with_text([
                LevelTextPart::Placeholder(0),
                LevelTextPart::Literal(literal),
            ])
            .with_alignment(
                [
                    LevelAlignment::Start,
                    LevelAlignment::Center,
                    LevelAlignment::End,
                ][usize::from(byte(1) >> 3 & 3) % 3],
            )
            .with_suffix(
                [Suffix::Tab, Suffix::Space, Suffix::Nothing][usize::from(byte(1) >> 5 & 3) % 3],
            );
        let list = document.add_list(ListDefinition::default().with_levels([level]));
        let instance = document.add_list_instance(ListInstance::new(list));
        let label_style = styles.get(1).copied().unwrap_or(first);
        paragraph.with_list(Some(ListItem::new(instance, 0, label_style)))
    } else {
        paragraph
    };
    let width = 1.0 + f64::from(byte(13)) * 3.0;
    if let Err(problem) = check_lines(book(), &document, &paragraph, width) {
        panic!("{problem}");
    }
    // The same paragraph on pages: a body `width` wide and up to 530 pt high.
    let flags = byte(14);
    let props = paragraph
        .props()
        .clone()
        .with_keep_next(flags & 1 != 0)
        .with_keep_lines(flags & 2 != 0)
        .with_widow_control(flags & 4 == 0)
        .with_page_break_before(flags & 8 != 0);
    let paragraph = paragraph.with_props(props);
    let height = 20.0 + f64::from(byte(15)) * 2.0;
    let setup = PageSetup::new(PageSize::new(Pt(width + 20.0), Pt(height + 20.0))).with_margins(
        Margins::default()
            .with_top(Pt(10.0))
            .with_bottom(Pt(10.0))
            .with_left(Pt(10.0))
            .with_right(Pt(10.0)),
    );
    // The text of the first section is in as many columns as bits 2 to 4 of byte 7 say, up to
    // the most Word allows, of their own widths, which may reach past the page, when bit 4 of
    // byte 11 says so, and with a line between them when bit 5 does. The second is in one
    // column or in the same ones as bit 6 says, between the same margins or others as bit 7
    // does.
    let columns = {
        let count = [1, 1, 2, 3, 5, 12, 45, 2][usize::from(byte(7) >> 2 & 7)];
        let spacing = |index: usize| Pt(f64::from(byte(8 + index % 3)) / 8.0);
        let columns = Columns::default()
            .with_count(count)
            .with_spacing(spacing(0))
            .with_separator(byte(11) & 32 != 0);
        if byte(11) & 16 != 0 {
            let own = (0..usize::from(count)).map(|index| {
                Column::default()
                    .with_width(Pt(f64::from(byte(9 + index % 5)) / 2.0))
                    .with_spacing(spacing(index))
            });
            columns.with_widths(own)
        } else {
            columns
        }
    };
    let second_columns = if byte(11) & 64 != 0 {
        columns.clone()
    } else {
        Columns::default()
    };
    let second_setup = if byte(11) & 128 != 0 {
        setup.with_margins(
            setup
                .margins()
                .with_top(Pt(15.0))
                .with_bottom(Pt(5.0))
                .with_left(Pt(4.0))
                .with_right(Pt(12.0)),
        )
    } else {
        setup
    };
    let copies = 1 + usize::from(flags >> 4 & 3);
    // Each copy with the floating tables before it, or, as the rows of a table, those in its
    // cell.
    let in_rows = byte(12) & 64 != 0;
    let mut blocks = (0..copies)
        .map(|_| {
            let mut copy = tables.clone();
            copy.push(paragraph.clone().into());
            copy
        })
        .collect::<Vec<_>>();
    // The last copies (two of three or four, so that a chain can reach past the start)
    // in a section of their own, which starts on a new page, on the same one, on an odd
    // or even page, or in the next column.
    let second = if flags & 128 != 0 {
        blocks.split_off(blocks.len().saturating_sub(if copies > 2 { 2 } else { 1 }))
    } else {
        Vec::new()
    };
    // The copies of the first section, if any, as the rows of a table with 1 pt borders
    // when bit 6 of byte 12 says so, the first a header row when bit 7 says so: rows are
    // cut over pages, and header rows repeated.
    let blocks = if in_rows && !blocks.is_empty() {
        let line = BorderSide::Line(Border::default().with_width(Pt(1.0)));
        let borders = TableBorders::default()
            .with_top(line)
            .with_start(line)
            .with_bottom(line)
            .with_end(line)
            .with_inside_horizontal(line);
        let rows: Vec<Row> = blocks
            .into_iter()
            .enumerate()
            .map(|(index, copy)| {
                Row::default()
                    .with_header(index == 0 && byte(12) & 128 != 0)
                    .with_cells(vec![Cell::default().with_blocks(copy)])
            })
            .collect();
        let table = Table::default()
            .with_grid([Pt(width)])
            .with_props(TableProps::default().with_borders(borders))
            .with_rows(rows);
        vec![table.into()]
    } else {
        blocks.concat()
    };
    let mut section = Section::new(setup)
        .with_columns(columns)
        .with_blocks(blocks);
    if flags & 64 != 0 {
        // A footer of the page fields, in a number format byte 12 gives and a case byte 13
        // gives; a title page and
        // even pages with their own frames when its bits say so.
        let formats = [
            NumberFormat::Decimal,
            NumberFormat::UpperRoman,
            NumberFormat::LowerLetter,
            NumberFormat::Ordinal,
            NumberFormat::Chicago,
            NumberFormat::DecimalZero,
            NumberFormat::None,
            NumberFormat::Other("hebrew1".to_owned()),
        ];
        let format = formats[usize::from(byte(12)) % formats.len()].clone();
        let cases = [
            FieldCase::AsWritten,
            FieldCase::Upper,
            FieldCase::Lower,
            FieldCase::FirstCap,
            FieldCase::Caps,
            FieldCase::LowerFirstCap,
            FieldCase::LowerCaps,
        ];
        let case = cases[usize::from(byte(13)) % cases.len()];
        let field = |kind| {
            let field = Field::new(kind, first).with_format(Some(format.clone()));
            Inline::Field(field.with_case(case))
        };
        let numbers = Paragraph::new(first).with_inlines([
            field(FieldKind::Page),
            field(FieldKind::NumPages),
            field(FieldKind::SectionPages),
        ]);
        let mut above = tables.clone();
        above.push(paragraph.clone().into());
        let mut header = HeaderFooterSet::default().with_primary(above);
        let mut footer = HeaderFooterSet::default().with_primary([numbers.clone().into()]);
        if byte(12) & 16 != 0 {
            header = header.with_first([numbers.clone().into()]);
            footer = footer.with_first([paragraph.clone().into()]);
            section = section.with_title_page(true);
        }
        if byte(12) & 32 != 0 {
            header = header.with_even([numbers.into()]);
            footer = footer.with_even([paragraph.clone().into()]);
        }
        section = section.with_headers(header).with_footers(footer);
    }
    document.add_section(section);
    if !second.is_empty() {
        let starts = [
            SectionStart::NextPage,
            SectionStart::Continuous,
            SectionStart::EvenPage,
            SectionStart::OddPage,
            SectionStart::NextColumn,
        ];
        let start = starts[usize::from(byte(3)) % starts.len()];
        document.add_section(
            Section::new(second_setup)
                .with_columns(second_columns)
                .with_start(start)
                .with_blocks(second.concat()),
        );
    }
    if let Err(problem) = check_pages(book(), &document, 512) {
        panic!("{problem}");
    }
});
