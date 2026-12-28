//! The document's settings and its sections as the IR's settings and sections.

use std::collections::HashMap;

use officewright_core::{PageSize, Pt};
use officewright_layout::ReportKind;
use officewright_layout::ir;

use super::{Once, Step, Translator};
use crate::model::{
    Border, BorderStyle, DocumentGrid, DocumentGridKind, HeaderFooterKind, LineNumbering,
    NotePosition, NoteProperties, NoteRestart, NumberFormat, Orientation, Section,
    SectionProperties, SectionStart, TextDirection, VerticalJustification,
};

/// Lists what a section has that the IR has no place for yet, so that the PDF shows the
/// section without it (#303); each once per document.
fn left_out(t: &mut Translator<'_>, properties: &SectionProperties) {
    // A side draws a line, or pictures (w:art), whose style is then not written.
    let drawn = |border: Option<&Border>| {
        border.is_some_and(|border| {
            border.art().is_some()
                || !matches!(
                    border.style(),
                    None | Some(BorderStyle::None | BorderStyle::Nil)
                )
        })
    };
    if properties.page_borders().is_some_and(|borders| {
        [
            borders.top(),
            borders.left(),
            borders.bottom(),
            borders.right(),
        ]
        .into_iter()
        .any(drawn)
    }) {
        t.report_once(
            Once::PageBorders,
            "page borders (w:pgBorders) are not drawn, here and in every other section that has them",
        );
    }
    // Every corpus file that numbers lines writes w:countBy; what Word does without it is
    // not known, so only a count of 1 or more is listed.
    if properties
        .line_numbering()
        .and_then(LineNumbering::count_by)
        .is_some_and(|count| count > 0)
    {
        t.report_once(
            Once::LineNumbers,
            "line numbers (w:lnNumType) are not drawn, here and in every other section that has them",
        );
    }
    if properties
        .grid()
        .and_then(DocumentGrid::kind)
        .is_some_and(|kind| kind != DocumentGridKind::Default)
    {
        t.report_once(
            Once::DocumentGrid,
            "the document grid (w:docGrid) is not followed, here and in every other section that has one",
        );
    }
    if properties
        .text_direction()
        .is_some_and(|direction| direction != TextDirection::LeftToRightTopToBottom)
    {
        t.report_once(
            Once::TextDirection,
            "vertical text (w:textDirection) is laid out horizontally, here and in every other section that has it",
        );
    }
}

/// The settings that apply to the whole document.
pub(super) fn settings(t: &mut Translator<'_>) -> ir::DocumentSettings {
    let settings = t.document.settings();
    let compat_mode = match settings.effective_compatibility_mode().value() {
        ..=11 => ir::CompatMode::Word2003,
        12 | 13 => ir::CompatMode::Word2007,
        14 => ir::CompatMode::Word2010,
        15.. => ir::CompatMode::Word2013,
    };
    // The legacy options and the compatibility settings, each once, in the order first
    // written; of one written twice, the last value counts, as the model's docs say. A
    // setting is on when set to true. The flags are passed when on.
    // Flags are kept and compared as `Flag`s, whose comparisons tests count.
    let mut values: Vec<(Flag, bool)> = Vec::new();
    let mut places: HashMap<Flag, usize> = HashMap::new();
    let mut set = |flag: ir::CompatFlag, on: bool| {
        let flag = Flag(flag);
        match places.get(&flag) {
            Some(&place) => {
                if let Some(value) = values.get_mut(place) {
                    value.1 = on;
                }
            }
            None => {
                places.insert(Flag(flag.0.clone()), values.len());
                values.push((flag, on));
            }
        }
    };
    for (option, on) in settings.compatibility_options() {
        set(ir::CompatFlag::from_name(option.to_xml()), on);
    }
    for setting in settings.compatibility_settings() {
        if setting.name() == "compatibilityMode" {
            continue;
        }
        let on = setting
            .value()
            .is_some_and(|value| matches!(value.trim(), "1" | "true" | "on"));
        set(ir::CompatFlag::from_name(setting.name()), on);
    }
    let flags: Vec<ir::CompatFlag> = values
        .into_iter()
        .filter(|(_, on)| *on)
        .map(|(flag, _)| flag.0)
        .collect();
    let decimal_separator = settings
        .decimal_symbol()
        .and_then(|symbol| symbol.chars().next())
        .filter(|c| !c.is_control())
        .unwrap_or('.');
    let hyphenation = ir::Hyphenation::default()
        .with_auto(settings.auto_hyphenation().unwrap_or(false))
        .with_zone(settings.hyphenation_zone().unwrap_or(Pt(18.0)))
        .with_consecutive_limit(
            settings
                .consecutive_hyphen_limit()
                .and_then(|limit| u32::try_from(limit.max(0)).ok())
                .unwrap_or(0),
        )
        .with_hyphenate_caps(!settings.do_not_hyphenate_caps().unwrap_or(false));
    ir::DocumentSettings::default()
        .with_compat_mode(compat_mode)
        .with_compat_flags(flags)
        .with_default_tab_stop(settings.default_tab_stop().unwrap_or(Pt(36.0)))
        .with_decimal_separator(decimal_separator)
        .with_even_and_odd_headers(settings.even_and_odd_headers().unwrap_or(false))
        .with_mirror_margins(settings.mirror_margins().unwrap_or(false))
        .with_gutter_at_top(settings.gutter_at_top().unwrap_or(false))
        .with_hyphenation(hyphenation)
}

/// The width of the text of a section's page: of its first column, between the margins
/// and without the gutter.
fn text_width(page: &ir::PageSetup, columns: &ir::Columns) -> Pt {
    let margins = page.margins();
    let width = page.size().width().0 - margins.left().0 - margins.right().0 - margins.gutter().0;
    let first = match columns.widths().first() {
        Some(column) => column.width().0,
        None => {
            let count = f64::from(columns.count().max(1));
            (width - (count - 1.0) * columns.spacing().0) / count
        }
    };
    Pt(first.max(0.0))
}

/// A section with its blocks.
pub(super) fn section<'a>(t: &mut Translator<'a>, section: Section<'a>) -> ir::Section {
    let properties = section.properties();
    left_out(t, properties);
    // A line unit of spacing is 12 pt without a document grid (E-paragraph-units, cases
    // 05 to 08), and the grid's pitch on a grid of lines, of lines and characters or of
    // characters: 24 pt in E-paragraph-units-line-grid, 18 pt in each grid of
    // E-paragraph-units-grids (#761). A grid without a pitch, or with one of less than the
    // twip a pitch has at least ([MS-DOC] sprmSDyaLinePitch), keeps the points, and that is
    // listed.
    let grid = properties.grid();
    let kind = grid.and_then(DocumentGrid::kind);
    t.line_unit = match kind {
        None | Some(DocumentGridKind::Default) => Some(Pt(12.0)),
        Some(_) => grid
            .and_then(DocumentGrid::line_pitch)
            .filter(|pitch| pitch.0 >= 1.0 / 20.0),
    };
    // A character unit on a grid of characters is the grid's character: the Normal style's
    // size and the grid's w:charSpace divided by 4096, in points (ECMA-376 Part 1, §17.6.5),
    // 11 and 10 pt in E-paragraph-units-char-grid (#761). [MS-DOC] defines the pitch and the
    // space of a grid of characters only alike (SClmOperand, clmEnforceGrid), so it is taken
    // to measure characters alike too, which no render shows.
    t.char_pitch = match kind {
        Some(DocumentGridKind::LinesAndChars | DocumentGridKind::SnapToChars) => {
            let space = grid.and_then(DocumentGrid::character_space).unwrap_or(0);
            let normal = t.formats.default_mark().size();
            Some(Pt((normal.0 + space as f64 / 4096.0).max(0.0)))
        }
        _ => None,
    };
    // Word's page when the document gives none: Letter, as Word writes into a new
    // document in the United States; margins the IR's defaults.
    let size = properties.page_size().unwrap_or(PageSize::LETTER);
    let written = properties.margins();
    let defaults = ir::Margins::default();
    let margins = ir::Margins::default()
        .with_top(written.top().unwrap_or(defaults.top()))
        .with_bottom(written.bottom().unwrap_or(defaults.bottom()))
        .with_left(written.left().unwrap_or(defaults.left()))
        .with_right(written.right().unwrap_or(defaults.right()))
        .with_header(written.header().unwrap_or(defaults.header()))
        .with_footer(written.footer().unwrap_or(defaults.footer()))
        .with_gutter(written.gutter().unwrap_or(defaults.gutter()));
    let page = ir::PageSetup::new(size)
        .with_orientation(match properties.orientation() {
            Some(Orientation::Landscape) => ir::Orientation::Landscape,
            _ => ir::Orientation::Portrait,
        })
        .with_margins(margins);
    let columns = properties
        .columns()
        .map_or_else(ir::Columns::default, |columns| {
            let count = columns
                .count()
                .and_then(|count| u16::try_from(count).ok())
                .filter(|&count| count > 0);
            let mut translated = ir::Columns::default()
                .with_count(count.unwrap_or(1))
                .with_spacing(columns.space().unwrap_or(Pt(36.0)))
                .with_separator(columns.separator().unwrap_or(false));
            // Columns of their own widths, unless they are of equal width (the default
            // when the document lists none): the first `w:num` of them where there are more
            // (Word's render of `E-columns-shape-more.docx`), and all of them where `w:num`
            // is not written, a hypothesis. Where there are fewer, Word gives the columns it
            // lacks no width, and no page shows their text (`E-columns-shape-fewer.docx`):
            // here the text goes on in those there are.
            if columns.equal_width() == Some(false) {
                let listed = columns.columns().iter();
                let listed = listed.take(count.map_or(usize::MAX, usize::from));
                translated = translated.with_widths(listed.map(|column| {
                    ir::Column::default()
                        .with_width(column.width().unwrap_or_default())
                        .with_spacing(column.space().unwrap_or_default())
                }));
            }
            translated
        });
    // The first column of a right-to-left section is the one on the right (ECMA-376 Part 1,
    // §17.6.1).
    let several = columns.widths().len() > 1 || columns.widths().is_empty() && columns.count() > 1;
    if several && properties.right_to_left() == Some(true) {
        t.report_once(
            Once::ColumnOrder,
            "the columns of a right-to-left section (w:bidi) are laid out from left to right, here and in every other section that has them",
        );
    }
    let start = match properties.start() {
        None | Some(SectionStart::NextPage) => ir::SectionStart::NextPage,
        Some(SectionStart::Continuous) => ir::SectionStart::Continuous,
        Some(SectionStart::EvenPage) => ir::SectionStart::EvenPage,
        Some(SectionStart::OddPage) => ir::SectionStart::OddPage,
        Some(SectionStart::NextColumn) => ir::SectionStart::NextColumn,
    };
    let page_numbering =
        properties
            .page_numbering()
            .map_or_else(ir::PageNumbering::default, |numbering| {
                ir::PageNumbering::default()
                    .with_format(
                        numbering
                            .format()
                            .map_or(ir::NumberFormat::Decimal, number_format),
                    )
                    .with_start(
                        numbering
                            .start()
                            .and_then(|start| u32::try_from(start.max(0)).ok()),
                    )
                    .with_chapter_style(
                        numbering
                            .chapter_style()
                            .and_then(|style| u8::try_from(style).ok()),
                    )
            });
    let vertical_align = match properties.vertical_justification() {
        None | Some(VerticalJustification::Top) => ir::PageVerticalAlign::Top,
        Some(VerticalJustification::Center) => ir::PageVerticalAlign::Center,
        Some(VerticalJustification::Both) => ir::PageVerticalAlign::Both,
        Some(VerticalJustification::Bottom) => ir::PageVerticalAlign::Bottom,
    };
    let settings = t.document.settings();
    // Word places and numbers footnotes as the section says only. It ignores the
    // settings' `w:footnotePr`: its placement (MS-OI29500 2.1.309 a), and its number
    // format, start and restart too, though sections without their own take those from
    // it by ECMA-376 Part 1 §17.11.11. Word's render of `E-footnote-numbering-settings`
    // numbers in decimal from 1 through the pages where the settings say lower-case
    // letters from 3, each page (#579). Endnotes are placed as the document says, not the
    // section (§17.11.22), and numbered as the section says only: Word ignores the
    // settings' number format, start and restart of endnotes too. Its render of
    // `E-endnote-numbering-settings` numbers a section without its own in lower-case
    // Roman from 1 where the settings say upper-case Roman from 3, each section (#699).
    let footnotes = notes(
        ir::NoteProps::footnotes(),
        &[(properties.footnotes(), Gives::Both)],
    );
    let endnotes = notes(
        ir::NoteProps::endnotes(),
        &[
            (settings.endnotes(), Gives::Placement),
            (properties.endnotes(), Gives::Numbering),
        ],
    );
    t.text_width = text_width(&page, &columns);
    t.section_width = t.text_width;
    let headers = t.header_footer_set(section, true);
    let footers = t.header_footer_set(section, false);
    let blocks = t.body_blocks(section.blocks());
    ir::Section::new(page)
        .with_columns(columns)
        .with_start(start)
        .with_title_page(properties.title_page().unwrap_or(false))
        .with_page_numbering(page_numbering)
        .with_vertical_align(vertical_align)
        .with_footnotes(footnotes)
        .with_endnotes(endnotes)
        .with_headers(headers)
        .with_footers(footers)
        .with_blocks(blocks)
}

impl<'a> Translator<'a> {
    /// The headers or footers in effect for a section, each translated once, with the
    /// document grid and the text width of the first section that has it, and copied
    /// into every section that has it. The copies are bounded: past [`MAX_COPIED`] bytes
    /// as [`weight`] counts them, or the size of the document's XML if that is more, a
    /// section gets no more of them, and that is listed.
    fn header_footer_set(&mut self, section: Section<'a>, header: bool) -> ir::HeaderFooterSet {
        let mut set = ir::HeaderFooterSet::default();
        let place = if header { "headers" } else { "footers" };
        for (kind, field) in [
            (HeaderFooterKind::Default, "primary"),
            (HeaderFooterKind::First, "first"),
            (HeaderFooterKind::Even, "even"),
        ] {
            let story = if header {
                section.header(kind)
            } else {
                section.footer(kind)
            };
            let Some(story) = story else {
                continue;
            };
            self.path.extend([Step::Field(place), Step::Field(field)]);
            if !self.header_footers.contains_key(&story.index()) {
                let blocks = self.blocks_in(None, story.blocks(), false);
                let weight = weight(&blocks);
                self.header_footers.insert(story.index(), (blocks, weight));
            }
            let limit = MAX_COPIED.max(self.document.xml_size);
            let copy = match self.header_footers.get(&story.index()) {
                Some((blocks, weight)) if self.copied.saturating_add(*weight) <= limit => {
                    self.copied += weight;
                    Some(blocks.clone())
                }
                _ => None,
            };
            match copy {
                Some(blocks) => {
                    set = match kind {
                        HeaderFooterKind::Default => set.with_primary(blocks),
                        HeaderFooterKind::First => set.with_first(blocks),
                        HeaderFooterKind::Even => set.with_even(blocks),
                    };
                }
                None => self.leave_out(ReportKind::FeatureUnsupported, || {
                    format!(
                        "a {} is left out: the copies of headers and footers in sections \
                         have reached their limit",
                        if header { "header" } else { "footer" }
                    )
                }),
            }
            self.path.truncate(self.path.len().saturating_sub(2));
        }
        set
    }
}

/// How much memory the copies of headers and footers in sections take at most, in
/// bytes as [`weight`] counts them, however small the document: a header of a few lines
/// in every section of a document of thousands of sections is not damage. A document
/// whose XML is larger may copy as much as its XML. Smaller in tests, which reach it.
const MAX_COPIED: usize = if cfg!(test) { 1 << 20 } else { 64 << 20 };

/// How many bytes of memory a copy of some blocks takes: every allocation a clone makes.
/// That is each block, row, cell, inline and tab stop, and what they own: a table's grid,
/// a paragraph's tab stops, the text of inlines, a symbol's font name, a bookmark's name, a
/// field's name, its number format's name and its result, an anchored object, and the
/// blocks of a text box. A part that is small in the document can take much more in the
/// IR: a table of thousands of grid columns, or empty paragraphs whose style gives 64 tab
/// stops. Tables nest no deeper than the IR allows, the results of fields hold no fields,
/// and text boxes hold no text boxes, which the IR refuses.
fn weight(blocks: &[ir::Block]) -> usize {
    blocks
        .iter()
        .map(|block| {
            size_of::<ir::Block>()
                + match block {
                    ir::Block::Paragraph(paragraph) => {
                        size_of_val(paragraph.props().tabs()) + inlines_weight(paragraph.inlines())
                    }
                    ir::Block::Table(table) => {
                        size_of_val(table.grid())
                            + table
                                .rows()
                                .iter()
                                .map(|row| {
                                    size_of::<ir::Row>()
                                        + row
                                            .cells()
                                            .iter()
                                            .map(|cell| {
                                                size_of::<ir::Cell>() + weight(cell.blocks())
                                            })
                                            .sum::<usize>()
                                })
                                .sum::<usize>()
                    }
                    _ => 0,
                }
        })
        .sum()
}

/// How many bytes of memory a copy of some inlines takes, as [`weight`] counts them.
fn inlines_weight(inlines: &[ir::Inline]) -> usize {
    inlines
        .iter()
        .map(|inline| {
            size_of::<ir::Inline>()
                + match inline {
                    ir::Inline::Text { text, .. } => text.len(),
                    ir::Inline::Symbol { font, .. } => font.len(),
                    ir::Inline::Field(field) => {
                        let name = match field.kind() {
                            ir::FieldKind::Other(name) => name.len(),
                            _ => 0,
                        };
                        let format = match field.format() {
                            Some(ir::NumberFormat::Other(name)) => name.len(),
                            _ => 0,
                        };
                        name + format + inlines_weight(field.result())
                    }
                    ir::Inline::Object(object) => content_weight(object.content()),
                    ir::Inline::Anchored(object) => {
                        size_of::<ir::AnchoredObject>() + content_weight(object.content())
                    }
                    // A copy of a link holds its target's pointer, which the links to it
                    // share; one of a bookmark its own name.
                    ir::Inline::Bookmark { name, .. } => name.len(),
                    _ => 0,
                }
        })
        .sum()
}

/// What an object's content owns: a text box its blocks, while a picture names an image
/// that every copy shares.
fn content_weight(content: &ir::ObjectContent) -> usize {
    match content {
        ir::ObjectContent::TextBox(text_box) => {
            size_of::<ir::TextBox>() + weight(text_box.blocks())
        }
        _ => 0,
    }
}

/// What a level of note properties gives the notes.
#[derive(Clone, Copy, PartialEq)]
enum Gives {
    /// Their placement and their numbering.
    Both,
    /// Their placement only.
    Placement,
    /// Their numbering only.
    Numbering,
}

/// Note properties: Word's defaults, then those of `levels` in turn, each over the ones
/// before, giving what each is marked to give.
fn notes(defaults: ir::NoteProps, levels: &[(Option<&NoteProperties>, Gives)]) -> ir::NoteProps {
    let mut props = defaults;
    for &(level, gives) in levels {
        let Some(level) = level else {
            continue;
        };
        if let Some(position) = level.position().filter(|_| gives != Gives::Numbering) {
            props = props.with_position(match position {
                NotePosition::PageBottom => ir::NotePosition::PageBottom,
                NotePosition::BeneathText => ir::NotePosition::BeneathText,
                NotePosition::SectionEnd => ir::NotePosition::SectionEnd,
                NotePosition::DocumentEnd => ir::NotePosition::DocumentEnd,
            });
        }
        if gives == Gives::Placement {
            continue;
        }
        if let Some(format) = level.number_format() {
            props = props.with_format(number_format(format));
        }
        if let Some(start) = level.start() {
            props =
                props.with_start(u16::try_from(start.clamp(0, i64::from(u16::MAX))).unwrap_or(1));
        }
        if let Some(restart) = level.restart() {
            props = props.with_restart(match restart {
                NoteRestart::Continuous => ir::NoteRestart::Continuous,
                NoteRestart::EachSection => ir::NoteRestart::EachSection,
                NoteRestart::EachPage => ir::NoteRestart::EachPage,
            });
        }
    }
    props
}

/// A number format; those the IR has no variant for keep their name.
pub(super) fn number_format(format: NumberFormat) -> ir::NumberFormat {
    match format {
        NumberFormat::Decimal => ir::NumberFormat::Decimal,
        NumberFormat::DecimalZero => ir::NumberFormat::DecimalZero,
        NumberFormat::LowerLetter => ir::NumberFormat::LowerLetter,
        NumberFormat::UpperLetter => ir::NumberFormat::UpperLetter,
        NumberFormat::LowerRoman => ir::NumberFormat::LowerRoman,
        NumberFormat::UpperRoman => ir::NumberFormat::UpperRoman,
        NumberFormat::Ordinal => ir::NumberFormat::Ordinal,
        NumberFormat::NumberInDash => ir::NumberFormat::NumberInDash,
        NumberFormat::CardinalText => ir::NumberFormat::CardinalText,
        NumberFormat::OrdinalText => ir::NumberFormat::OrdinalText,
        NumberFormat::DollarText => ir::NumberFormat::DollarText,
        NumberFormat::Hex => ir::NumberFormat::Hex,
        NumberFormat::Chicago => ir::NumberFormat::Chicago,
        NumberFormat::ChineseCounting => ir::NumberFormat::ChineseCounting,
        NumberFormat::ChineseCountingThousand => ir::NumberFormat::ChineseCountingThousand,
        NumberFormat::ChineseLegalSimplified => ir::NumberFormat::ChineseLegalSimplified,
        NumberFormat::Bullet => ir::NumberFormat::Bullet,
        NumberFormat::None => ir::NumberFormat::None,
        other => ir::NumberFormat::Other(other.to_xml().to_owned()),
    }
}

/// A compatibility flag as the key of a map; in tests, each comparison of two is counted,
/// so that a test sees what a lookup costs.
struct Flag(ir::CompatFlag);

impl std::hash::Hash for Flag {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl PartialEq for Flag {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(test)]
        super::work(|work| work.flags += 1);
        self.0 == other.0
    }
}

impl Eq for Flag {}

#[cfg(test)]
mod tests {
    use super::*;

    // Rows and anchored objects never dominate a header's memory as documents write
    // them, so their terms in `weight` are tested here: each row is a cell and a
    // paragraph too, and an anchored object's box is small next to the picture's
    // image, which the IR holds once.
    #[test]
    fn weighs_rows_and_anchored_objects_at_least_at_their_size() {
        let mut document = ir::Document::default();
        let mark = document.add_run_style(ir::RunStyle::default());
        let image = document.add_image(ir::ImageData::new(ir::ImageFormat::Png, vec![0u8; 4]));
        let paragraph = |inlines: Vec<ir::Inline>| -> ir::Block {
            ir::Paragraph::new(mark).with_inlines(inlines).into()
        };
        let row = ir::Row::default().with_cells(vec![
            ir::Cell::default().with_blocks(vec![paragraph(Vec::new())]),
        ]);
        let table = |rows: usize| -> ir::Block {
            ir::Table::default()
                .with_rows(vec![row.clone(); rows])
                .into()
        };
        // Each more row weighs at least a row, its cell and its paragraph.
        let one_more = weight(&[table(2)]) - weight(&[table(1)]);
        assert!(one_more >= size_of::<ir::Row>() + size_of::<ir::Cell>() + size_of::<ir::Block>());
        // An anchored object weighs at least its inline and its box.
        let anchored = ir::Inline::Anchored(Box::new(ir::AnchoredObject::new(
            ir::ObjectContent::Picture(ir::Picture::new(image)),
            ir::Size::new(Pt(1.0), Pt(1.0)),
            ir::HorizontalAnchor::default(),
            ir::VerticalAnchor::default(),
        )));
        let with = weight(&[paragraph(vec![anchored])]);
        let without = weight(&[paragraph(Vec::new())]);
        assert!(with - without >= size_of::<ir::Inline>() + size_of::<ir::AnchoredObject>());
    }

    #[test]
    fn passes_the_formats_of_numbers_the_ir_has_and_others_by_name() {
        let formats = [
            (NumberFormat::NumberInDash, ir::NumberFormat::NumberInDash),
            (NumberFormat::CardinalText, ir::NumberFormat::CardinalText),
            (NumberFormat::OrdinalText, ir::NumberFormat::OrdinalText),
            (NumberFormat::DollarText, ir::NumberFormat::DollarText),
            (NumberFormat::Hex, ir::NumberFormat::Hex),
            (
                NumberFormat::ChineseCounting,
                ir::NumberFormat::ChineseCounting,
            ),
            (
                NumberFormat::ChineseCountingThousand,
                ir::NumberFormat::ChineseCountingThousand,
            ),
            (
                NumberFormat::ChineseLegalSimplified,
                ir::NumberFormat::ChineseLegalSimplified,
            ),
            (
                NumberFormat::Hebrew1,
                ir::NumberFormat::Other("hebrew1".into()),
            ),
            (
                NumberFormat::TaiwaneseCounting,
                ir::NumberFormat::Other("taiwaneseCounting".into()),
            ),
        ];
        for (format, expected) in formats {
            assert_eq!(number_format(format), expected, "{format:?}");
        }
    }
}
