//! Breaking a paragraph into lines, as Word does: first fit, line by line, at the last
//! place where a line may end; then each line's height and its alignment.

// reason: the layout itself uses this once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module do.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use std::ops::Range;
use std::sync::Arc;

use officewright_core::Pt;

use crate::breaks::{
    BreakMap, Opportunity, PLACEHOLDER_BREAK, PLACEHOLDER_MARK, PLACEHOLDER_OBJECT, PLACEHOLDER_TAB,
};
use crate::display::{rise_at, room_past_frame};
use crate::fonts::{Choice, Fonts};
use crate::ir::{
    Alignment, BreakKind, CompatFlag, CompatMode, Document, Inline, InlineObject, LevelAlignment,
    LineSpacing, ObjectContent, Paragraph, PositionTab, PositionTabAlignment, PositionTabBase,
    RunStyle, RunStyleId, TabKind, TabLeader,
};
use crate::itemize::{
    InlinePath, Item, Itemized, TextRun, drawn_size, report_shaped, request, text_metrics,
};
use crate::metrics::LineMetrics;
use crate::paragraph::{BoxLayout, frame_size};
use crate::report::{Location, ReportKind};
use crate::shape::{ShapedRun, Shaper, ShapingFace};
use crate::tabs::{Stop, TabStops};
use crate::wrap::{self, Around, Kept};

/// Where the baseline of a line of exact height is, as a share of the height from its
/// top: Word's renders of `E-line-exact.docx` (Calibri 11 in lines of 8, 12, 20 and 30
/// pt, and a 28 pt run in a 20 pt line) put it there whatever the font and its size,
/// within the 0.12 pt of the printer's grid.
const EXACT_BASELINE: f64 = 0.8;

/// The length of the line that separates notes from the text above them, in points: two
/// inches, as Word draws it in the references of `generated/contract-de`,
/// `cv-en-academic` and `invoice-en-decimal`, whose columns are 453.5 and 468 pt wide,
/// within the 0.65 pt of their rasters.
pub(crate) const SEPARATOR_LENGTH: f64 = 144.0;

/// How far past the end of a line a piece or a tab stop may reach and still fit:
/// rounding in sums of advances, and in the end itself, which is the page's width less
/// its margins and indents (612 − 43.2 − 43.2 is just below 525.6). Also how far after
/// a place a tab stop must be for a tab there to go to it ([`TabStops::next`]).
///
/// [`TabStops::next`]: crate::tabs::TabStops::next
pub(crate) const EPSILON: f64 = 1e-9;

/// How close to the least width that holds a paragraph with absolute position tabs the
/// width a column takes for it is, in points (`Breaker::fitted_width`), and how many times
/// the search for it tries a width: text in the middle of the column halves what is missing
/// each time, and few tabs start that over.
const FITTED_WITHIN: f64 = 1.0 / 64.0;
const FITTED_ROUNDS: usize = 100;

/// The share of their width by which the spaces of a justified line may narrow so that the
/// next word fits on it, as Word 2013 and later narrow them (#497), as far as
/// [`WORD_PAST_END`] lets the word reach past the end. Measured by the fonts' advances,
/// over the spaces of the line up to the word: Word holds the word with them narrowed by
/// 20.0 % in `word-rules/E-justify-narrow` (case 16) and by 24.8 % in
/// `generated/contract-ru` («суммы»), and breaks before it at 25.1 % in
/// `business/form-gsa-pacs-series-form` («products.») and at 25.7 % in `E-justify-narrow`
/// (case 04). In modes 11 to 14 Word never narrows them (`E-justify-narrow-11`, `-12` and
/// `-14`). Hypotheses: the share itself between 24.8 % and 25.1 %, and that two spaces in a
/// row, no-break spaces and spaces of another size count as any others.
const SPACE_SHRINK: f64 = 0.25;

/// The share of the width of the next word, with the spaces before it, that may reach past
/// the end of a justified line that holds the word by narrowing its spaces
/// ([`SPACE_SHRINK`]). Measured in `word-rules/E-justify-narrow`, where words that need
/// the same share of the spaces are held or not: Word holds "at" with 34.8 % of it past
/// the end and breaks before "time" with 35.6 %, both after 14 spaces. The nearest lines
/// of other documents in mode 15 are "Series" in `business/form-gsa-pacs-series-form`,
/// held at 32.7 %, and «з» in `generated/letter-uk`, not held at 38.2 %. A hypothesis:
/// that the share does not depend on the number of spaces. The cases near it all have 14
/// spaces, and they fit as well a rule that holds the word while its spaces narrow by at
/// most half the share by which they would widen without it. Hypotheses too: that a word
/// ends at a hyphen or a soft hyphen within it, so that its part up to there is weighed
/// alone and the line may end there, and that a word after a tab is weighed as any other.
const WORD_PAST_END: f64 = 0.35;

/// How many clusters after a cut are shaped again at most when HarfRust marks none of
/// them safe to break before, which bounds the work per line in a run kerned
/// throughout. Where the shaped pieces meet there, the shaping of the one before ends as
/// at the end of a text: a kerning pair may be lost, and in a joining script the form of
/// a letter may change. It takes a word of more than this many clusters without a place
/// safe to break.
const RESHAPE_WINDOW: usize = 64;

/// The most times a line beside floating objects is fitted to the room the height it took
/// leaves it before it is fitted once more to the room of the tallest it took, and reported.
/// A line takes the room the height of the line before gives it, so a line of the same
/// height as the one before is fitted once.
const WRAP_ROUNDS: usize = 4;

/// Where first fit ends a line.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fit {
    /// The unit after the line's last.
    end: usize,
    end_kind: LineEnd,
    /// Whether the line ends at a soft hyphen whose hyphen fits, which it draws.
    hyphen: bool,
    /// Whether the line holds a piece too wide for any line.
    overflow: bool,
    /// The first tab that starts past the end of the line, with no place before it
    /// where the line may end: it and the tabs after it hang like the spaces there.
    hanging_tab: Option<usize>,
    /// Whether the line holds a tab to a stop past its end that Word takes before mode
    /// 15 ([`Cursor::tab`]), so that the line may be wider than its room.
    beyond: bool,
    /// How far past its end the line may reach, narrowing its spaces to justify it.
    squeeze: f64,
}

/// What a tab to a stop past the end of a line does ([`Cursor::tab`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PastEnd {
    /// Word 2013 and later: the line ends before a tab to a start stop past its end, and
    /// an end stop past it is taken at the end; in table cells and text boxes too, a
    /// hypothesis until a Word render.
    Wrap,
    /// Before mode 15: a start stop of the paragraph's own past the end is taken, but not
    /// one over a floating object the line meets ([`Breaker::objects_past_end`]).
    Take,
    /// Before mode 15, in a table cell or a text box, or in a part of a line that ends at
    /// a floating object, and a list label's tab in every mode: the tab reaches the end.
    Reach,
}

/// What shaping again at a cut replaced: the units at `first`, now `len` others.
#[derive(Clone, Debug)]
struct Splice {
    first: usize,
    len: usize,
    replaced: Vec<Unit>,
}

/// A line of a paragraph. Beside floating objects that leave it room in more than one part
/// of the column (`crate::wrap`), a line is the row of all those parts: its text fills them
/// from left to right, going on from one to the next where it wraps, and their pieces are
/// its pieces, each where it is drawn. The parts share the line's top, baseline and height,
/// so that whatever stacks lines down a page, a cell or a box takes such a row as one line.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Line {
    /// What is on the line, in order, each where it is drawn.
    pub(crate) pieces: Vec<Piece>,
    /// The bytes of the break text the line holds.
    pub(crate) range: Range<usize>,
    /// Where the line may start and end, from the start edge of the column: the
    /// paragraph's indents; in parts, the start of the first part that holds pieces and the
    /// end of the last.
    pub(crate) start: Pt,
    pub(crate) end_edge: Pt,
    /// The width of the column it is laid out for.
    pub(crate) column: Pt,
    /// The width of what is on the line, without the spaces that hang at its end: in
    /// parts, from the line's start to the end of what its last part with pieces holds.
    pub(crate) width: Pt,
    /// How far the line's text reaches above and below its baseline, and the leading
    /// its fonts add.
    pub(crate) ascent: Pt,
    pub(crate) descent: Pt,
    /// How far the line's lowest glyph reaches below its baseline, negative when all of
    /// them are above it: each run's descent at the size it is drawn at, less its rise
    /// (its position, a superscript's rise), which the height of the line does not take;
    /// the list label's too, which adds none to that height. What draws no glyphs, such as
    /// a tab without a leader, counts only on a line of nothing else: its descent then.
    pub(crate) glyph_descent: Pt,
    /// How far what the line holds reaches above its baseline with the leading its fonts
    /// add: the top of the line but for the room its line spacing adds.
    pub(crate) natural_top: Pt,
    /// The height, after the paragraph's line spacing.
    pub(crate) height: Pt,
    /// The baseline, from the top of the line.
    pub(crate) baseline: Pt,
    /// The room multiple line spacing adds below the text, a part of `height` that may
    /// reach past the bottom of the body.
    pub(crate) below_text: Pt,
    /// Why the line ends: in parts, why the last that holds pieces does.
    pub(crate) end: LineEnd,
    /// Whether the line holds a piece too wide for any line, which reaches past its
    /// end and is reported.
    pub(crate) overflow: bool,
    /// The room above the line that a floating object it goes below takes: the line's top
    /// is that far below the bottom of the line before, or the paragraph's top.
    pub(crate) above: Pt,
    /// The parts of the column that floating objects beside the line leave it, from left
    /// to right, which narrow its edges; empty where none is beside it.
    pub(crate) parts: Vec<Part>,
    /// The floating objects the line meets past its end, from the start edge of the column
    /// across, where a tab takes no stop ([`Breaker::objects_past_end`]).
    pub(crate) objects: Vec<(Pt, Pt)>,
}

#[cfg(test)]
thread_local! {
    /// How many times this thread asked a line for its room down the page
    /// ([`Line::advance`]): for the tests of what laying out over pages costs.
    pub(crate) static ADVANCED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Line {
    /// How far down the page the line takes room: its height, and the room above it.
    pub(crate) fn advance(&self) -> f64 {
        #[cfg(test)]
        ADVANCED.with(|advanced| advanced.set(advanced.get() + 1));
        self.above.0 + self.height.0
    }

    /// The room of each of the line's parts.
    pub(crate) fn rooms(&self) -> Vec<(Pt, Pt)> {
        self.parts.iter().map(|part| part.room).collect()
    }

    /// What a layout that keeps the line as it is needs of it (`Around::kept`).
    pub(crate) fn kept(&self) -> Kept {
        Kept {
            above: self.above,
            rooms: self.rooms(),
            objects: self.objects.clone(),
            column: self.column,
        }
    }

    /// The pieces of each of the line's parts, from left to right: all of them, for a line
    /// that is not in parts.
    pub(crate) fn part_pieces(&self) -> impl Iterator<Item = &[Piece]> {
        let whole = self.parts.is_empty().then_some(0..self.pieces.len());
        whole
            .into_iter()
            .chain(self.parts.iter().map(|part| part.pieces.clone()))
            .map(|range| self.pieces.get(range).unwrap_or(&[]))
    }

    /// Whether the line wraps: it ends where what follows does not fit, or its text goes
    /// on from one of its parts to a later one, the parts it leaves empty where what would
    /// start them does not fit there included: its last part that holds pieces is not its
    /// first.
    pub(crate) fn wraps(&self) -> bool {
        self.end == LineEnd::Wrap
            || self
                .parts
                .iter()
                .rposition(|part| !part.pieces.is_empty())
                .is_some_and(|last| last > 0)
    }
}

/// A part of a line beside floating objects (see [`Line`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Part {
    /// The part of the column, from its start edge, that the objects leave the line there,
    /// which narrows its edges.
    pub(crate) room: (Pt, Pt),
    /// The line's pieces in the part: none where the line ends in a part before it.
    pub(crate) pieces: Range<usize>,
}

/// Why a line ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineEnd {
    /// The next word does not fit.
    Wrap,
    /// A line break.
    Break,
    /// A page break.
    PageBreak,
    /// A column break.
    ColumnBreak,
    /// The paragraph ends.
    Paragraph,
}

/// A piece of a line.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Piece {
    /// Where it starts, from the start edge of the column.
    pub(crate) x: Pt,
    pub(crate) width: Pt,
    pub(crate) kind: PieceKind,
    /// Whether it comes after the last content of the line and hangs past its edge, as
    /// the spaces at its end and a tab that starts past it do: such pieces count for no
    /// width, justification leaves them alone, and they are not underlined.
    pub(crate) hanging: bool,
}

/// What a piece of a line is.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PieceKind {
    /// Glyphs `glyphs` of `run`, the shaped text of item `item`, which stand for bytes
    /// `text` of the drawn text. Justification widens each space by `space_extra` and
    /// adds `cluster_extra` after each cluster, the last one too unless `last_extra`
    /// is false.
    Text {
        item: usize,
        run: Arc<ShapedRun>,
        glyphs: Range<usize>,
        text: Range<usize>,
        scale: Scale,
        space_extra: Pt,
        cluster_extra: Pt,
        last_extra: bool,
    },
    /// The hyphen drawn where a line ends at a soft hyphen of item `item`.
    Hyphen {
        item: usize,
        run: Arc<ShapedRun>,
        scale: Scale,
    },
    /// A tab of item `item`, with what fills it.
    Tab { item: usize, leader: TabLeader },
    /// A break of item `item`.
    Break { item: usize },
    /// An inline object `height` high, or an anchored object or a note mark (no
    /// height), of item `item`.
    Object { item: usize, height: Option<Pt> },
}

impl PieceKind {
    /// The item it is of.
    fn item(&self) -> usize {
        match self {
            Self::Text { item, .. }
            | Self::Hyphen { item, .. }
            | Self::Tab { item, .. }
            | Self::Break { item }
            | Self::Object { item, .. } => *item,
        }
    }
}

/// A piece of a paragraph that a line does not split: a cluster of glyphs or a piece
/// that is not text.
#[derive(Clone, Debug)]
struct Unit {
    /// Its bytes of the break text.
    range: Range<usize>,
    kind: UnitKind,
    /// Its width; a tab's comes from where it is.
    width: Pt,
}

#[derive(Clone, Debug)]
enum UnitKind {
    /// Glyphs `glyphs` of `run`, standing for bytes `text` of the drawn text.
    Glyphs {
        item: usize,
        run: Arc<ShapedRun>,
        glyphs: Range<usize>,
        text: Range<usize>,
    },
    Tab {
        item: usize,
    },
    Break {
        item: usize,
        kind: BreakKind,
    },
    /// An inline object, `width` wide and `height` high.
    Object {
        item: usize,
        height: Pt,
    },
    /// An anchored object or a note mark: no width.
    Zero {
        item: usize,
    },
}

impl UnitKind {
    fn item(&self) -> usize {
        match self {
            Self::Glyphs { item, .. }
            | Self::Tab { item }
            | Self::Break { item, .. }
            | Self::Object { item, .. }
            | Self::Zero { item } => *item,
        }
    }
}

/// How a text item's glyphs are measured.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Scale {
    /// Points per design unit, the character scale (`w:w`) included.
    pub(crate) per_unit: f64,
    /// The spacing after each character (`w:spacing`).
    pub(crate) letter_spacing: Pt,
}

/// A glyph of a line, where it is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PlacedGlyph {
    pub(crate) glyph: officewright_font::GlyphId,
    /// From the start edge of the column.
    pub(crate) x: Pt,
    /// Up from the baseline.
    pub(crate) y: Pt,
    /// Its advance, the spacing after it included.
    pub(crate) advance: Pt,
    /// The byte offset in the drawn text of the first character it stands for.
    pub(crate) cluster: usize,
}

impl Piece {
    /// The glyphs of the piece, each where it is drawn: their advances, the spacing
    /// after each character, and what justification adds. `itemized` is the
    /// paragraph's.
    pub(crate) fn glyphs(&self, itemized: &Itemized) -> Vec<PlacedGlyph> {
        let (run, glyphs, text, scale, space_extra, cluster_extra, last_extra) = match &self.kind {
            PieceKind::Text {
                run,
                glyphs,
                text,
                scale,
                space_extra,
                cluster_extra,
                last_extra,
                ..
            } => (
                run,
                glyphs.clone(),
                Some(text.clone()),
                *scale,
                *space_extra,
                *cluster_extra,
                *last_extra,
            ),
            PieceKind::Hyphen { run, scale, .. } => (
                run,
                0..run.glyphs().len(),
                None,
                *scale,
                Pt(0.0),
                Pt(0.0),
                false,
            ),
            _ => return Vec::new(),
        };
        let shaped = run.glyphs().get(glyphs.clone()).unwrap_or(&[]);
        // The run's text starts before the piece's: clusters are offsets in the run.
        let run_start = text.as_ref().map(|text| {
            text.start
                .saturating_sub(shaped.first().map_or(0, |glyph| glyph.cluster))
        });
        let mut placed = Vec::with_capacity(shaped.len());
        let mut x = self.x.0;
        // The design units of the cluster so far, for the spacing after it.
        let mut cluster_units = 0i64;
        for (index, glyph) in shaped.iter().enumerate() {
            let mut advance = f64::from(glyph.x_advance) * scale.per_unit;
            cluster_units += i64::from(glyph.x_advance);
            let next = shaped.get(index + 1);
            if next.is_none_or(|next| next.cluster != glyph.cluster) {
                advance += cluster_spacing(cluster_units, scale);
                cluster_units = 0;
                if let (Some(start), Some(text)) = (run_start, &text) {
                    let end = next.map_or(text.end, |next| start + next.cluster);
                    let cluster = itemized.text.get(start + glyph.cluster..end).unwrap_or("");
                    let spaces = cluster.chars().filter(|&ch| stretches(ch)).count();
                    advance += spaces as f64 * space_extra.0;
                }
                if next.is_some() || last_extra {
                    advance += cluster_extra.0;
                }
            }
            placed.push(PlacedGlyph {
                glyph: glyph.glyph,
                x: Pt(x + f64::from(glyph.x_offset) * scale.per_unit),
                y: Pt(f64::from(glyph.y_offset) * scale.per_unit),
                advance: Pt(advance),
                cluster: run_start.map_or(0, |start| start + glyph.cluster),
            });
            x += advance;
        }
        placed
    }
}

/// The paragraph a line breaker breaks, and where.
#[derive(Clone, Copy)]
pub(crate) struct Input<'p> {
    pub(crate) document: &'p Document,
    pub(crate) paragraph: &'p Paragraph,
    /// The width of the column.
    pub(crate) width: Pt,
    /// The paragraph's place, for the report.
    pub(crate) location: &'p Location,
    /// Whether the paragraph is in a table cell, which decides what a tab to a stop past
    /// the end of its line does (see `past_end`).
    pub(crate) cell: bool,
    /// The floating objects its lines go around, if any.
    pub(crate) around: Option<&'p Around<'p>>,
    /// The text boxes its objects show, laid out, in the order of their items: a line is as
    /// tall as the frame of a box fitted to its text.
    pub(crate) boxes: &'p [BoxLayout],
    /// Whether the paragraph is in a text box.
    pub(crate) in_box: bool,
}

/// What the line breaker works with.
pub(crate) struct Breaker<'p, 'f, 'b> {
    document: &'p Document,
    paragraph: &'p Paragraph,
    itemized: &'p Itemized,
    fonts: &'f mut Fonts<'b>,
    shaper: &'f mut Shaper,
    location: &'p Location,
    /// The break text: the drawn text, with a character standing for each item that
    /// is not text.
    text: String,
    /// Where each item starts in the break text.
    starts: Vec<usize>,
    breaks: BreakMap,
    units: Vec<Unit>,
    scales: Vec<Option<Scale>>,
    tabs: TabStops,
    /// The width of the column.
    width: Pt,
    overflow_reported: bool,
    /// What the last call of `settle` replaced, if it shaped again.
    splice: Option<Splice>,
    /// How far the list label moves the first line's start.
    label_shift: Pt,
    /// Whether the paragraph is in a table cell.
    cell: bool,
    /// The floating objects its lines go around, if any.
    around: Option<&'p Around<'p>>,
    /// The text boxes its objects show, laid out.
    boxes: &'p [BoxLayout],
    /// The part of the column floating objects leave the line being fitted, which narrows
    /// its edges.
    room: Option<(Pt, Pt)>,
    /// Whether a later part of the same line follows the part being fitted, which then
    /// stays empty where what starts it does not fit (`Breaker::fit`).
    part_follows: bool,
    /// The floating objects the line being fitted meets past its end, from the start edge
    /// of the column across ([`Breaker::objects_past_end`]).
    objects: Vec<(Pt, Pt)>,
    /// Whether the paragraph is in a text box.
    in_box: bool,
    /// Whether the lines are tried in a column's width, not laid out
    /// (`Breaker::fitted_width`): then they narrow no space.
    measures: bool,
}

impl<'p, 'f, 'b> Breaker<'p, 'f, 'b> {
    /// A breaker for the paragraph of `input`, from its itemized text and the shaped
    /// run of each text item, as `shape_runs` gives them.
    pub(crate) fn new(
        input: Input<'p>,
        itemized: &'p Itemized,
        shaped: &[Option<Arc<ShapedRun>>],
        fonts: &'f mut Fonts<'b>,
        shaper: &'f mut Shaper,
    ) -> Self {
        let Input {
            document,
            paragraph,
            width,
            location,
            cell,
            around,
            boxes,
            in_box,
        } = input;
        let (text, starts) = break_text(itemized);
        let props = paragraph.props();
        let breaks = BreakMap::new(&text, props.word_wrap());
        let tabs = TabStops::new(props, document.settings(), paragraph.list().is_some());
        let mut breaker = Self {
            document,
            paragraph,
            itemized,
            fonts,
            shaper,
            location,
            text,
            starts,
            breaks,
            units: Vec::new(),
            scales: Vec::new(),
            tabs,
            width,
            overflow_reported: false,
            splice: None,
            label_shift: Pt(0.0),
            cell,
            around,
            boxes,
            room: None,
            part_follows: false,
            objects: Vec::new(),
            in_box,
            measures: false,
        };
        breaker.scales = breaker.measure_items();
        breaker.units = breaker.make_units(shaped);
        breaker.label_shift = breaker.label_shift();
        breaker
    }

    /// How far a list label moves the start of the first line from where the paragraph's
    /// indents put it: a label aligned at the end ends there, one centred is centred there
    /// (design 7.3).
    fn label_shift(&self) -> Pt {
        let Some(label) = self.itemized.label else {
            return Pt(0.0);
        };
        let width: f64 = self
            .units
            .iter()
            .filter(|unit| unit.kind.item() < label.text)
            .map(|unit| unit.width.0)
            .sum();
        Pt(match label.alignment {
            LevelAlignment::Start => 0.0,
            LevelAlignment::Center => -width / 2.0,
            LevelAlignment::End => -width,
        })
    }

    /// How each text item's glyphs are measured.
    fn measure_items(&mut self) -> Vec<Option<Scale>> {
        let itemized = self.itemized;
        let mut scales = Vec::with_capacity(itemized.items.len());
        for item in &itemized.items {
            let Item::Text(run) = item else {
                scales.push(None);
                continue;
            };
            let face = run.face.and_then(|id| self.fonts.face(id));
            let style = self.document.run_style(run.style);
            let letter_spacing = style.map_or(Pt(0.0), |style| style.letter_spacing());
            scales.push(face.map(|face| Scale {
                per_unit: run.size.0 / f64::from(face.face().units_per_em().max(1))
                    * run.h_scale(style, &face),
                letter_spacing,
            }));
        }
        scales
    }

    /// The units of every item, in order.
    fn make_units(&self, shaped: &[Option<Arc<ShapedRun>>]) -> Vec<Unit> {
        let mut units = Vec::new();
        let mut shaped = shaped.iter();
        for (index, item) in self.itemized.items.iter().enumerate() {
            let start = self.starts.get(index).copied().unwrap_or(0);
            match item {
                Item::Text(run) => match shaped.next() {
                    Some(Some(result)) => {
                        units.extend(self.clusters(index, result, run.range.clone(), start));
                    }
                    // Without a face nothing is drawn, but the text keeps its place.
                    _ => units.push(Unit {
                        range: start..start + run.range.len(),
                        kind: UnitKind::Zero { item: index },
                        width: Pt(0.0),
                    }),
                },
                Item::Tab(_) | Item::PositionTab(..) => units.push(Unit {
                    range: start..start + PLACEHOLDER_TAB.len_utf8(),
                    kind: UnitKind::Tab { item: index },
                    width: Pt(0.0),
                }),
                Item::Break(kind, _) => units.push(Unit {
                    range: start..start + PLACEHOLDER_BREAK.len_utf8(),
                    kind: UnitKind::Break {
                        item: index,
                        kind: *kind,
                    },
                    width: Pt(0.0),
                }),
                Item::Object(path) => {
                    let (width, height) = self.object_size(index, path);
                    units.push(Unit {
                        range: start..start + PLACEHOLDER_OBJECT.len_utf8(),
                        kind: UnitKind::Object {
                            item: index,
                            height,
                        },
                        width,
                    });
                }
                Item::NoteReference(..) => units.push(Unit {
                    range: start..start + PLACEHOLDER_MARK.len_utf8(),
                    kind: UnitKind::Zero { item: index },
                    width: Pt(0.0),
                }),
                Item::Separator(wide, _) => units.push(Unit {
                    range: start..start + PLACEHOLDER_MARK.len_utf8(),
                    kind: UnitKind::Zero { item: index },
                    width: self.separator_length(*wide),
                }),
                Item::Anchored(_) => units.push(Unit {
                    range: start..start,
                    kind: UnitKind::Zero { item: index },
                    width: Pt(0.0),
                }),
            }
        }
        units
    }

    /// The clusters of `run`, the shaped bytes `text` of the drawn text of item
    /// `item`, which starts at `start` of the break text.
    fn clusters(
        &self,
        item: usize,
        run: &Arc<ShapedRun>,
        text: Range<usize>,
        start: usize,
    ) -> Vec<Unit> {
        let scale = self.scales.get(item).copied().flatten();
        let glyphs = run.glyphs();
        let mut units = Vec::new();
        let mut first = 0;
        while first < glyphs.len() {
            let cluster = glyphs.get(first).map_or(0, |glyph| glyph.cluster);
            let mut end = first + 1;
            while glyphs
                .get(end)
                .is_some_and(|glyph| glyph.cluster == cluster)
            {
                end += 1;
            }
            let next = glyphs.get(end).map_or(text.len(), |glyph| glyph.cluster);
            let advance = design_advance(run, &(first..end));
            let width = scale.map_or(Pt(0.0), |scale| {
                Pt(advance as f64 * scale.per_unit + cluster_spacing(advance, scale))
            });
            units.push(Unit {
                range: start + cluster..start + next.max(cluster),
                kind: UnitKind::Glyphs {
                    item,
                    run: Arc::clone(run),
                    glyphs: first..end,
                    text: text.start + cluster..text.start + next.max(cluster),
                },
                width,
            });
            first = end;
        }
        units
    }

    /// The width and height the inline object of item `item`, at `path`, takes: the size of
    /// its frame and the room it takes past it ([`room_past_frame`]).
    fn object_size(&self, item: usize, path: &InlinePath) -> (Pt, Pt) {
        match inline_at(self.paragraph.inlines(), path) {
            Some(Inline::Object(object)) => {
                let size = frame_size(self.boxes, item, object.size());
                let shown = (object.content(), size);
                let extent = room_past_frame(self.document, shown, object.effect_extent());
                (
                    Pt((size.width().0 + extent.left().0 + extent.right().0).max(0.0)),
                    Pt((size.height().0 + extent.top().0 + extent.bottom().0).max(0.0)),
                )
            }
            _ => (Pt(0.0), Pt(0.0)),
        }
    }

    /// The narrowest column the paragraph fits in without a word broken between its
    /// characters: its widest stretch between two places a line may end, the spaces that
    /// end it left out, with the indents of the line it starts, to the end indent, and the
    /// hyphen it ends in at a soft hyphen. Word's minimum width of a cell's content
    /// (design 8.2): its widest word, as Word's renders of `E-table-autofit-*` show.
    /// Spaces at the paragraph's start stay on its first line, which then ends before the
    /// word after them if that does not fit there, as the line breaker ends it: that word
    /// needs the narrower of the first line with the spaces and the next line. Hypotheses
    /// until a Word render: tabs take no room here, and a list label and the paragraph's
    /// indents count as on a line.
    pub(crate) fn min_width(&mut self) -> Pt {
        let end_indent = self.paragraph.props().indent().end().0;
        let mut widest: f64 = 0.0;
        let mut first = true;
        // The spaces before anything else on the first line.
        let mut leading = 0.0;
        let (mut stretch, mut spaces) = (0.0, 0.0);
        for index in 0..self.units.len() {
            let Some(unit) = self.units.get(index).cloned() else {
                break;
            };
            let mut ends = self.breaks.at(unit.range.end).is_some();
            match &unit.kind {
                UnitKind::Break { .. } => ends = true,
                UnitKind::Tab { .. } => {}
                UnitKind::Glyphs { text, .. } if is_space(self.itemized, text) => {
                    spaces += unit.width.0;
                }
                _ => {
                    stretch += spaces + unit.width.0;
                    spaces = 0.0;
                }
            }
            if ends {
                if stretch > 0.0 {
                    let hyphen = if self.ends_in_soft_hyphen(index) {
                        self.hyphen_width(index).0
                    } else {
                        0.0
                    };
                    widest = widest.max(self.stretch_width(stretch + hyphen, first, leading));
                    first = false;
                } else if self.starts_text(index + 1) {
                    // A page or column break the paragraph begins with.
                    leading = 0.0;
                } else if first && !matches!(unit.kind, UnitKind::Break { .. }) {
                    leading += spaces;
                } else {
                    first = false;
                }
                stretch = 0.0;
                spaces = 0.0;
            }
        }
        if stretch > 0.0 {
            widest = widest.max(self.stretch_width(stretch, first, leading));
        }
        Pt(widest + end_indent)
    }

    /// The room a stretch `width` wide between two places a line may end takes from the
    /// column's start edge: on a later line from its indent; on the first line from its
    /// indent after the `leading` spaces before it, or, when spaces came before it, on the
    /// next line, whichever is narrower.
    fn stretch_width(&self, width: f64, first: bool, leading: f64) -> f64 {
        let (later, _) = self.edges(false);
        if !first {
            return later.0 + width;
        }
        let (start, _) = self.edges(true);
        let on_first = start.0 + leading + width;
        if leading > 0.0 {
            on_first.min(later.0 + width)
        } else {
            on_first
        }
    }

    /// The width the paragraph takes with no line wrapped, in a column as wide as the
    /// breaker's: its widest line, from the column's start edge to the line's end, and on
    /// to the end indent. For a column wider than any line, so that only its breaks end
    /// lines. The places of absolute position tabs move with the column's edges, so a
    /// paragraph with such tabs takes the width they fit in (`Breaker::fitted_width`), at
    /// least `min`, the paragraph's least width.
    pub(crate) fn max_width(mut self, min: Pt) -> Pt {
        let mut items = self.itemized.items.iter();
        if items.any(|item| matches!(item, Item::PositionTab(..))) {
            return self.fitted_width(min);
        }
        let end_indent = self.paragraph.props().indent().end().0;
        let mut widest: f64 = 0.0;
        let mut start = 0;
        let mut first = true;
        while start < self.units.len() {
            let mut fit = self.fit(start, first);
            fit.end = fit.end.max(start + 1);
            let end = fit.end;
            let line = self.place(start, fit, first);
            widest = widest.max(line.start.0 + line.width.0);
            start = end;
            first = self.starts_text(start);
        }
        Pt(widest + end_indent)
    }

    /// The width of a column that holds each line a paragraph with absolute position tabs
    /// breaks into in a wide column: the least from `min` on, to [`FITTED_WITHIN`]. A tab past
    /// its place goes to the next line in every column, so such a paragraph may take more
    /// lines than its breaks end. An ordinary tab after text at the middle or the end may take
    /// a later stop in a wider column, so that a column a little wider than one that holds a
    /// line may wrap it again: the search starts from `min`, the least width the column gets,
    /// since a narrower one says nothing of it. That Word fits a column so is a hypothesis
    /// until a Word render (#785).
    ///
    /// Each width tried is wider than the last by what a line of it lacks, which every width
    /// between the two lacks as well, so that no width that holds the lines is passed over.
    /// What is lacking at the middle of the column takes twice as much, so once it is little
    /// the width grows by twice that.
    fn fitted_width(mut self, min: Pt) -> Pt {
        self.measures = true;
        let mut ends = self.line_ends();
        // Text at the end of the column leaves a tab after it only the room an end indent
        // past the column's edge gives, and whether a stop lies there depends on the width. In
        // this wide column such text ends right before a stop, so that the tab stays on its
        // line if it does in any.
        if let Some(stop) = self.tabs.next(self.width) {
            self.width = Pt(stop.position.0 - FITTED_WITHIN);
            let other = self.line_ends();
            let units = |(end, _): &(usize, bool)| *end;
            let further = || ends.iter().map(units).lt(other.iter().map(units));
            if other.len() < ends.len() || other.len() == ends.len() && further() {
                ends = other;
            }
        }
        let mut width = min.0;
        for _ in 0..FITTED_ROUNDS {
            self.width = Pt(width);
            let mut start = 0;
            let mut lack: f64 = 0.0;
            for &(end, hyphen) in &ends {
                lack = lack.max(self.lack(start, end, hyphen));
                start = end;
            }
            if lack <= EPSILON {
                break;
            }
            width += if lack > FITTED_WITHIN / 2.0 {
                lack
            } else {
                2.0 * lack
            };
        }
        Pt(width)
    }

    /// The unit after the last of each line, by first fit in the column, and whether the line
    /// draws the hyphen of the soft hyphen it ends at.
    fn line_ends(&mut self) -> Vec<(usize, bool)> {
        let mut ends = Vec::new();
        let mut start = 0;
        while start < self.units.len() {
            let fit = self.fit(start, self.starts_text(start));
            start = fit.end.max(start + 1);
            ends.push((start, fit.hyphen));
        }
        ends
    }

    /// How much wider the column of a table cell has to be, at least, so that the line from
    /// unit `start` holds the units before `end`, and the `hyphen` it draws: how far one of
    /// them is past the line's end, or a position tab past its place. It follows [`fit`](Self::fit), without the narrowing
    /// of spaces, and goes on where that ends the line.
    ///
    /// A tab to a stop past the end reaches the end only, and what does not fit after it has
    /// room once the tab goes to its stop. So a second cursor, `taken`, takes every tab to its
    /// stop: where the line does not hold a unit, that is how far the unit is past the end.
    fn lack(&mut self, start: usize, end: usize, hyphen: bool) -> f64 {
        let (left, right) = self.edges(self.starts_text(start));
        let (mut cursor, mut taken) = (Cursor::new(left), Cursor::new(left));
        let label_end = self.label_end();
        // Where the paragraph's own content starts, as in `fit`.
        let mut own = left;
        let mut lack: f64 = 0.0;
        // Something at `x` that has to be at `end` at the most, and is at `taken` once every
        // tab before it goes to its stop.
        let mut needs = |x: Pt, taken: Pt, end: Pt| {
            if x.0 > end.0 + EPSILON {
                lack = lack.max(taken.0 - end.0);
            }
        };
        for unit in self.units.get(start..end).unwrap_or_default() {
            let item = unit.kind.item();
            match &unit.kind {
                UnitKind::Tab { .. } => {
                    if let Some(tab) = self.position_tab(item) {
                        let stop = self.position_stop(tab, right);
                        // After nothing but a list label the tab stays past its place, but not
                        // past the end: a space after the label takes room before it.
                        let place = if cursor.x.0 > own.0 + EPSILON {
                            stop.position
                        } else {
                            right
                        };
                        needs(cursor.x, taken.x, place);
                        cursor.position_tab(stop);
                        taken.position_tab(stop);
                    } else {
                        needs(cursor.x, taken.x, right);
                        let rule = if item >= label_end {
                            self.past_end()
                        } else {
                            PastEnd::Reach
                        };
                        let next = self.tabs.next(cursor.x);
                        let next = next.filter(|stop| stop.kind == TabKind::Start);
                        if let Some(stop) = next.filter(|_| rule == PastEnd::Wrap) {
                            needs(stop.position, stop.position, right);
                        }
                        // In a column that holds what is before the tab.
                        cursor = Cursor::new(Pt(cursor.x.0.min(right.0)));
                        cursor.tab(&self.tabs, right, rule, &self.objects);
                        // An end stop past the end is at the end in mode 15.
                        let stop = self.tabs.next(taken.x);
                        let stop = stop
                            .filter(|stop| rule != PastEnd::Wrap || stop.kind != TabKind::End)
                            .map_or(right.0, |stop| stop.position.0.max(right.0));
                        taken.tab(&self.tabs, Pt(stop), rule, &self.objects);
                    }
                }
                UnitKind::Glyphs { text, .. } if is_space(self.itemized, text) => {
                    cursor.space(unit.width, false);
                    taken.space(unit.width, false);
                }
                kind => {
                    let what = self.decimal_char(kind);
                    cursor.add(unit.width, what);
                    taken.add(unit.width, what);
                    if shows(self.itemized, unit) {
                        needs(cursor.x, taken.x, right);
                    }
                }
            }
            if item < label_end {
                own = cursor.x;
            }
        }
        // Beside a tab that goes to the next line a line may end at a soft hyphen that has no
        // room for its hyphen in any column, such as after text at the column's edge.
        if hyphen && self.ends_in_soft_hyphen(end - 1) {
            let x = Pt(cursor.x.0 + self.hyphen_width(end - 1).0);
            needs(x, x, right);
        }
        lack
    }

    /// Breaks the paragraph into lines, around the floating objects it goes around.
    pub(crate) fn lines(self) -> Vec<Line> {
        self.lines_after(Vec::new(), 0)
    }

    /// The lines `kept` of an earlier layout of the paragraph, then its text after them
    /// broken into lines again. The text of the lines kept is the same in both layouts;
    /// what comes after may differ, so that the first new line starts with exactly what
    /// follows them. For a paragraph that goes around no floating objects.
    pub(crate) fn lines_from(mut self, kept: Vec<Line>) -> Vec<Line> {
        let start = kept.last().map_or(0, |last| {
            let item = last.pieces.last().map(|piece| piece.kind.item());
            self.cut_at(last.range.end, item)
        });
        self.lines_after(kept, start)
    }

    /// The unit that starts what follows the lines of an earlier layout that end before byte
    /// `at` of the break text with a piece of item `last`: the first from there on, but for
    /// what takes no text and is on those lines already. The text around the cut is shaped
    /// again as [`settle`](Self::settle) does where a line wraps, and a cluster that the text
    /// now has across the cut is taken apart there.
    fn cut_at(&mut self, at: usize, last: Option<usize>) -> usize {
        let placed = |unit: &Unit| {
            unit.range.start < at
                || (unit.range.is_empty() && last.is_some_and(|last| unit.kind.item() <= last))
        };
        let after = self.units.partition_point(placed);
        let across = after.checked_sub(1).filter(|&before| {
            self.units
                .get(before)
                .is_some_and(|unit| unit.range.end > at)
        });
        let start = match across {
            Some(unit) => self.take_apart(unit, at).unwrap_or(unit),
            None => self.settle(0, after, LineEnd::Wrap),
        };
        self.splice = None;
        start
    }

    /// The lines `lines`, then those from unit `start` on.
    fn lines_after(mut self, mut lines: Vec<Line>, mut start: usize) -> Vec<Line> {
        let kept = lines.len();
        // Where the next line would start down the page, among floating objects.
        let mut y = self.around.map(|around| around.origin.1);
        loop {
            // A line break at the very end: an empty line follows, with the paragraph mark.
            let empty = start > 0 && start >= self.units.len();
            let first = !empty && self.starts_text(start);
            let before = lines.last().map(|line| line.height.0);
            let (end, line, last) = self.around(
                lines.len(),
                (start, first, before),
                &mut y,
                |breaker, start, first| {
                    if empty {
                        (start, breaker.empty_line(start), true)
                    } else {
                        breaker.next_line(start, first)
                    }
                },
            );
            lines.push(line);
            if last {
                break;
            }
            start = end;
        }
        self.report_drawn(lines.get(kept..).unwrap_or(&[]));
        lines
    }

    /// The empty line after a line break that ends the paragraph, whose units end at `end`.
    fn empty_line(&mut self, end: usize) -> Line {
        let fit = Fit {
            end,
            end_kind: LineEnd::Paragraph,
            hyphen: false,
            overflow: false,
            hanging_tab: None,
            beyond: false,
            squeeze: 0.0,
        };
        let mut line = self.place(end, fit, false);
        self.set_height(&mut line, true);
        line
    }

    /// Reports what could not be shaped as its face asks in the text that `lines` draw
    /// shaped apart from its run: the hyphen of a soft hyphen a line ends at, and a piece
    /// shaped again at the cut a line ends at (`Breaker::settle`). Such text has fewer
    /// characters than its run, so the bound on the glyphs of a character can refuse it
    /// although the run was kept. Only the text a line draws is reported: `fit` measures
    /// the hyphen at every soft hyphen it passes, and a piece shaped again may be undone
    /// (#408). The pieces of the runs themselves were reported where they were shaped,
    /// which this repeats to no effect.
    fn report_drawn(&mut self, lines: &[Line]) {
        for piece in lines.iter().flat_map(|line| &line.pieces) {
            let (PieceKind::Text { item, run, .. } | PieceKind::Hyphen { item, run, .. }) =
                &piece.kind
            else {
                continue;
            };
            if run.nominal().is_none() && run.replaced_glyphs() == 0 {
                continue;
            }
            let Some(Item::Text(text_run)) = self.itemized.items.get(*item) else {
                continue;
            };
            if let Some(face) = text_run.face.and_then(|id| self.fonts.face(id)) {
                report_shaped(self.fonts, &face, run, self.location);
            }
        }
    }

    /// The line from unit `start`, the paragraph's `first` or not, fitted, aligned and of
    /// its height; with the unit after its last, and whether it is the paragraph's last.
    fn next_line(&mut self, start: usize, first: bool) -> (usize, Line, bool) {
        let fit = self.fit(start, first);
        let (end, mut line) = self.refit(start, fit, first);
        let line_end = line.end;
        let last =
            end >= self.units.len() && !(line_end == LineEnd::Break && end == self.units.len());
        self.align(&mut line, last);
        self.set_height(&mut line, last);
        (end, line, last)
    }

    /// Line `index` of the paragraph, from unit `start`, its `first` or not, in the room the
    /// floating objects the paragraph goes around leave it, if any, `make` fitting each of
    /// its parts from a unit as the paragraph's first line or not (`Breaker::row`);
    /// `before` is the height of the line before. A line laid out before that stays takes
    /// the room it had, in a column as wide as it had. Any other is fitted in the room a line
    /// as high as the one before has from `y`, its top down the page; where the height it then
    /// takes leaves it other room, it is fitted again in that, up to [`WRAP_ROUNDS`] times.
    /// `y` moves on below it.
    fn around(
        &mut self,
        index: usize,
        (start, first, before): (usize, bool, Option<f64>),
        y: &mut Option<f64>,
        mut make: impl FnMut(&mut Self, usize, bool) -> (usize, Line, bool),
    ) -> (usize, Line, bool) {
        self.room = None;
        let Some(around) = self.around else {
            return make(self, start, first);
        };
        // The cuts that shaped the units at the end of a part again: those of the line
        // before stay, those of a round given up are undone, the last first.
        let mut splices = Vec::new();
        if let Some(kept) = around.kept.get(index) {
            self.objects.clone_from(&kept.objects);
            let column = std::mem::replace(&mut self.width, kept.column);
            let (end, mut line, last) =
                self.row(&kept.rooms, (start, first), &mut splices, &mut make);
            self.width = column;
            line.above = kept.above;
            line.objects.clone_from(&kept.objects);
            return (end, line, last);
        }
        let (column, top) = (around.origin.0, y.unwrap_or(around.origin.1));
        let (from, to) = self.edges(first);
        let edges = (column + from.0, column + to.0);
        let mut height = before.unwrap_or(around.estimate);
        let mut tallest: f64 = 0.0;
        let mut round = 0;
        let across = (column, column + self.width.0);
        // How far the line has gone down for want of a part that takes anything.
        let mut down = 0.0;
        loop {
            let room_at = |height| {
                let mut room =
                    wrap::room_within(around.exclusions, top + down, height, across, edges);
                room.above += down;
                room
            };
            let room = room_at(height);
            for splice in splices.drain(..).rev() {
                self.undo(splice, 0);
            }
            let rooms: Vec<(Pt, Pt)> = room
                .spans
                .iter()
                .map(|&(from, to)| (Pt(from - column), Pt(to - column)))
                .collect();
            self.objects =
                self.objects_past_end(around.exclusions, column, top + room.above, height);
            let (mut end, mut line, mut last) =
                self.row(&rooms, (start, first), &mut splices, &mut make);
            // Where no part takes anything, the line goes down to where the first band
            // it meets ends.
            if end == start && start < self.units.len() && !rooms.is_empty() {
                let at = top + room.above;
                let below = around
                    .exclusions
                    .iter()
                    .filter(|exclusion| exclusion.meets(at, at + height))
                    .map(|exclusion| exclusion.bottom)
                    .fold(f64::INFINITY, f64::min);
                if below > at && below.is_finite() {
                    down = below - top;
                    continue;
                }
                (end, line, last) = self.row(&[], (start, first), &mut splices, &mut make);
            }
            line.above = Pt(room.above);
            line.objects.clone_from(&self.objects);
            tallest = tallest.max(line.height.0);
            // The objects past the line's end are those of its own height too (#741):
            // one it meets only at the height it takes leaves its room as it is.
            let settled = room_at(line.height.0) == room
                && self.objects_past_end(
                    around.exclusions,
                    column,
                    top + room.above,
                    line.height.0,
                ) == self.objects;
            round += 1;
            if settled || round > WRAP_ROUNDS {
                if !settled {
                    self.fonts.report_once(
                        ReportKind::FeatureUnsupported,
                        self.location,
                        "a line beside a floating object whose room changes its height is \
                         fitted to the room of the tallest it took"
                            .to_owned(),
                    );
                }
                *y = Some(top + line.advance());
                return (end, line, last);
            }
            height = if round == WRAP_ROUNDS {
                tallest
            } else {
                line.height.0
            };
            down = 0.0;
        }
    }

    /// The line from unit `start`, the paragraph's `first` or not, as `make` fits it in
    /// `rooms`, the parts of the column floating objects leave it from left to right, or
    /// between its edges where there are none. Its text fills the parts in turn, going on
    /// to the next where a part wraps, or where what would start a part that is not the
    /// last does not fit in it, which leaves that part empty (`Breaker::fit`); a part after
    /// one that ends otherwise, after the paragraph's end, or before an absolute position
    /// tab whose place the text has passed, which goes to it on the next line, stays empty.
    /// While no part holds any of the line's text, the next is fitted as the line is, the
    /// paragraph's first or not. The parts make one line, whose height is that of all their
    /// text (see [`Line`]). The cut each part ends at that is shaped again goes into
    /// `splices`, in order. Returns the unit after the line's last, the line, and whether it
    /// is the paragraph's last.
    fn row(
        &mut self,
        rooms: &[(Pt, Pt)],
        (start, first): (usize, bool),
        splices: &mut Vec<Splice>,
        make: &mut impl FnMut(&mut Self, usize, bool) -> (usize, Line, bool),
    ) -> (usize, Line, bool) {
        self.fit_separator(rooms, start, first);
        let mut parts = rooms.iter().peekable();
        self.room = parts.next().copied();
        self.part_follows = parts.peek().is_some();
        let (mut end, mut line, mut last) = make(self, start, first);
        splices.extend(self.splice.take());
        if let Some(room) = self.room {
            line.parts.push(Part {
                room,
                pieces: 0..line.pieces.len(),
            });
        }
        let mut joined = false;
        let mut passed = self.passed_place(start, end);
        while let Some(&room) = parts.next() {
            let from = line.pieces.len();
            if !last && line.end == LineEnd::Wrap && !passed {
                self.room = Some(room);
                self.part_follows = parts.peek().is_some();
                let (next, part, next_last) = make(self, end, first && end == start);
                splices.extend(self.splice.take());
                // The line starts where its first part that holds pieces does.
                if line.pieces.is_empty() {
                    line.start = part.start;
                }
                line.pieces.extend(part.pieces);
                line.range.end = line.range.end.max(part.range.end);
                line.end_edge = part.end_edge;
                line.width = Pt(part.start.0 + part.width.0 - line.start.0);
                line.end = part.end;
                line.overflow |= part.overflow;
                passed = self.passed_place(end, next);
                (end, last, joined) = (next, next_last, true);
            }
            line.parts.push(Part {
                room,
                pieces: from..line.pieces.len(),
            });
        }
        if joined {
            self.set_height(&mut line, last);
        }
        self.room = None;
        self.part_follows = false;
        (end, line, last)
    }

    /// Whether the text from unit `start` to `end`, which the line's current part holds, is
    /// followed by an absolute position tab whose place that part or one before it holds, so
    /// that no later part of the line does.
    fn passed_place(&self, start: usize, end: usize) -> bool {
        let tab = self
            .units
            .get(end)
            .and_then(|unit| self.position_tab(unit.kind.item()));
        let (Some(tab), Some((_, to))) = (tab, self.room) else {
            return false;
        };
        end > start && self.position_stop(tab, to).position.0 <= to.0 + EPSILON
    }

    /// Makes the separator that the line from unit `start` begins with, if it does, no longer
    /// than the widest of `rooms`, the parts of the column floating objects leave the line, as
    /// it is no longer than a narrow column: a hypothesis until a Word render.
    fn fit_separator(&mut self, rooms: &[(Pt, Pt)], start: usize, first: bool) {
        let separator = self.units.get(start).and_then(|unit| match unit.kind {
            UnitKind::Zero { item } => match self.itemized.items.get(item) {
                Some(Item::Separator(wide, _)) => Some(*wide),
                _ => None,
            },
            _ => None,
        });
        let Some(wide) = separator else {
            return;
        };
        let mut length = self.separator_length(wide).0;
        let mut widest: f64 = 0.0;
        for &room in rooms {
            self.room = Some(room);
            let (from, to) = self.edges(first);
            widest = widest.max(to.0 - from.0);
        }
        if widest > 0.0 {
            length = length.min(widest);
        }
        if let Some(unit) = self.units.get_mut(start) {
            unit.width = Pt(length);
        }
    }

    /// How long a separator is, one as wide as the column (`wide`) or not:
    /// [`SEPARATOR_LENGTH`], or as wide as a narrower column (a hypothesis until a Word
    /// render).
    fn separator_length(&self, wide: bool) -> Pt {
        if wide {
            self.width
        } else {
            Pt(SEPARATOR_LENGTH.min(self.width.0))
        }
    }

    /// The line from unit `start` that first fit chose, placed: after shaping again the
    /// run a cut divides where its shaping depends on what follows. Shaping again can
    /// make the line wider (a kerned pair cut apart, which a soft hyphen does not stop);
    /// then first fit runs again over the units as they are now shaped, which ends the
    /// line at the place before, or without its hyphen. Returns the unit after the
    /// line's last, and the line.
    fn refit(&mut self, start: usize, fit: Fit, first: bool) -> (usize, Line) {
        let (_, right) = self.edges(first);
        let mut fit = fit;
        fit.end = self.settle(start, fit.end, fit.end_kind);
        let mut splice = self.splice.take();
        loop {
            // Every line takes at least one unit, so that breaking ends; a part of a line
            // that a later part follows may stay empty, as the last part takes one.
            if fit.end <= start && start < self.units.len() && self.room.is_none() {
                fit.end = start + 1;
            }
            let mut line = self.place(start, fit, first);
            // Indents wider than the column leave no room, not less than none.
            let room = (right.0 - line.start.0).max(0.0);
            let fits = line.width.0 <= room + EPSILON + fit.squeeze || fit.beyond;
            if fits || fit.end_kind != LineEnd::Wrap || line.overflow {
                // The cut the line ends at stays shaped again, unless the line is fitted
                // again (`Breaker::around`).
                self.splice = splice;
                return (fit.end, line);
            }
            let again = self.fit(start, first);
            // Each step goes to a line that ends earlier, or at the same place without
            // its hyphen (`rank`), so the loop ends: first fit over the units as they
            // are now shaped, if it gives such a line; else the line drops its hyphen;
            // else it gives up its last unit that takes room, with what follows it; a
            // single one stays, reported. In a part that a later part follows, first fit
            // over the units as they are now shaped leaves the part empty before that.
            let rank = |fit: &Fit| (fit.end, fit.hyphen);
            let last_wide = (start + 1..fit.end)
                .rev()
                .find(|&i| self.units.get(i).is_some_and(|unit| unit.width.0 > 0.0));
            fit = if rank(&again) < rank(&fit) {
                again
            } else if fit.hyphen {
                Fit {
                    hyphen: false,
                    ..fit
                }
            } else if let Some(end) = last_wide {
                Fit {
                    end,
                    hyphen: false,
                    hanging_tab: fit.hanging_tab.filter(|&tab| tab < end),
                    ..fit
                }
            } else {
                if let Some(kind) = self.units.get(start).map(|unit| unit.kind.clone()) {
                    self.report_overflow(&kind);
                }
                line.overflow = true;
                self.splice = splice;
                return (fit.end, line);
            };
            // The cut given up keeps nothing of its shaping: the text around it is as
            // first shaped again, for the cut that follows.
            if let Some(splice) = splice.take() {
                fit.end = self.undo(splice, fit.end);
            }
            fit.end = self.settle(start, fit.end, fit.end_kind);
            splice = self.splice.take();
        }
    }

    /// Puts back the units `splice` replaced, and returns the unit `end` of the units
    /// with the splice as a unit of those without it: the one that starts at the same
    /// place of the text, or the last before it.
    fn undo(&mut self, splice: Splice, end: usize) -> usize {
        let at = self
            .units
            .get(end)
            .map_or(self.text.len(), |unit| unit.range.start);
        let Splice {
            first,
            len,
            replaced,
        } = splice;
        let count = replaced.len();
        let removed = self.units.len().min(first.saturating_add(len));
        self.units.splice(first.min(removed)..removed, replaced);
        if end <= first {
            end
        } else if end >= first + len {
            end - len + count
        } else {
            (first..first + count)
                .rev()
                .find(|&index| {
                    self.units
                        .get(index)
                        .is_some_and(|unit| unit.range.start <= at)
                })
                .unwrap_or(first)
        }
    }

    /// Whether a line that starts at unit `start` is the first of the paragraph's text, with
    /// its first-line indent and label: before it come at most the page and column breaks
    /// the paragraph begins with (`Itemized::leading`).
    fn starts_text(&self, start: usize) -> bool {
        start.checked_sub(1).is_none_or(|before| {
            self.units
                .get(before)
                .is_some_and(|unit| unit.kind.item() < self.itemized.leading)
        })
    }

    /// The edges of a line, from the start edge of the column: the paragraph's indents,
    /// narrowed to the room floating objects leave the line where they are past them.
    fn edges(&self, first: bool) -> (Pt, Pt) {
        let indent = self.paragraph.props().indent();
        let start = indent.start().0
            + if first {
                indent.first_line().0 + self.label_shift.0
            } else {
                0.0
            };
        let end = self.width.0 - indent.end().0;
        match self.room {
            Some((from, to)) => (Pt(start.max(from.0)), Pt(end.min(to.0))),
            None => (Pt(start), Pt(end)),
        }
    }

    /// Where the line that starts at unit `start` ends, by first fit.
    fn fit(&mut self, start: usize, first: bool) -> Fit {
        let (left, right) = self.edges(first);
        let mut cursor = Cursor::new(left);
        // How far past its end a justified line may reach: it narrows its spaces, from
        // Word 2013 on. Documents saved in earlier modes keep their spaces
        // (`E-justify-narrow-11`, `-12` and `-14`; the EC documents of business/, mode 14,
        // lose up to a quarter of their lines to narrowing).
        let justified = !self.measures
            && self.paragraph.props().alignment() == Alignment::Both
            && self.document.settings().compat_mode() >= CompatMode::Word2013;
        // How far past its end a line may reach that narrows `spaces`.
        let squeeze = |spaces: f64| {
            if justified {
                SPACE_SHRINK * spaces
            } else {
                0.0
            }
        };
        // How far past its end the line may reach where text added now ends its last word,
        // `word` wide with the spaces before it: the text after the line's last place to
        // end so far, which would go to the next line if the line ended there.
        let reach = |cursor: &Cursor, word: f64| {
            squeeze(cursor.narrowable()).min(WORD_PAST_END * word.max(0.0))
        };
        // The width of that last word so far. It is the text's own width, not how far the
        // line's end moved: text after a tab that ends or centres it moves the end by less.
        // That a word after a tab may reach as far as any other is a hypothesis.
        let mut word = 0.0;
        // What a line that ends here may narrow: its spaces before its last text. The words
        // it holds were weighed as they were added, so a mark or an object that does not
        // show after the last one takes nothing from what the line may narrow for it.
        let held = |cursor: &Cursor| squeeze(cursor.inner_spaces);
        // The unit after the last place the line may end, where it would fit, whether
        // that place is a soft hyphen, and how far past its end the line may reach when
        // it ends there.
        let mut candidate: Option<(usize, bool, f64)> = None;
        let mut overflow = false;
        let mut hanging_tab: Option<usize> = None;
        let past_end = self.past_end();
        // The items of the list label and its suffix: the label's tab keeps its line, and
        // takes no stop past the end (`Breaker::label_end`).
        let label_end = self.label_end();
        // Whether the line holds anything of the paragraph's own that shows, before the unit
        // at hand: not spaces, floating objects or the list label. A tab counts, as text
        // does before a tab in `E-tab-margin`; that a line that holds only tabs ends before
        // one to a stop past its end, and only spaces or floating objects do not, are
        // hypotheses until a Word render.
        let mut shown = false;
        // Where the paragraph's own content starts on the line: after a list label.
        let mut own = left;
        // The tab to a stop past the end that Word takes before mode 15, if the line
        // holds one: the text after it does not wrap, and the line ends at the next
        // place it may end.
        let mut beyond: Option<usize> = None;
        let wrap = |end: usize,
                    hyphen: bool,
                    overflow: bool,
                    hanging_tab: Option<usize>,
                    beyond: Option<usize>,
                    squeeze: f64| Fit {
            end,
            end_kind: LineEnd::Wrap,
            hyphen,
            overflow,
            hanging_tab: hanging_tab.filter(|&tab| tab < end),
            beyond: beyond.is_some_and(|tab| tab < end),
            squeeze,
        };
        let mut index = start;
        while let Some(unit) = self.units.get(index).cloned() {
            match &unit.kind {
                UnitKind::Break { kind, .. } => {
                    // Floating objects that only the paragraph's end follows after a page or
                    // column break stay on the break's line, as they take no line of their
                    // own on the next page (#476; a hypothesis until a Word render). Those
                    // before text go with it, as the heading after a page break and a text
                    // box does in Word's render of `letter-dol-cobra-election-notice`. After
                    // a line break the paragraph's mark has a line of its own, and they go
                    // on it.
                    let after = index + 1;
                    let floats = self
                        .units
                        .get(after..)
                        .unwrap_or_default()
                        .iter()
                        .take_while(|next| next.range.is_empty())
                        .count();
                    let page = matches!(kind, BreakKind::Page | BreakKind::Column);
                    let end = if page && after + floats == self.units.len() {
                        self.units.len()
                    } else {
                        after
                    };
                    return Fit {
                        end,
                        end_kind: line_end(*kind),
                        hyphen: false,
                        overflow,
                        hanging_tab,
                        beyond: beyond.is_some(),
                        squeeze: held(&cursor),
                    };
                }
                UnitKind::Tab { item } if self.position_tab(*item).is_some() => {
                    let tab = self.position_tab(*item).unwrap_or_default();
                    let stop = self.position_stop(tab, right);
                    // A line past the place ends before the tab, which goes to it on the
                    // next line (ECMA-376 Part 1, §17.3.3.23; `E-ptab`, cases 03a and 05a). A
                    // tab at the start of a line stays there and takes no room (cases 03a and
                    // 03b), so that no line is left without text for it, though the line after
                    // a first line with an indent of its own may start before the place.
                    // Hypotheses until Word renders them (#785): so does a tab after the list
                    // label alone, one at the start of a part of a line beside floating
                    // objects, and one right at its place; and such a part ends before a tab
                    // to a place in a later one.
                    let past =
                        cursor.x.0 > stop.position.0 + EPSILON && cursor.x.0 > own.0 + EPSILON;
                    let later = self.part_follows && stop.position.0 > right.0 + EPSILON;
                    if past || later {
                        return wrap(index, false, overflow, hanging_tab, beyond, held(&cursor));
                    }
                    cursor.position_tab(stop);
                    shown = true;
                }
                UnitKind::Tab { item } => {
                    // A tab after spaces that already hang past the end of the line
                    // starts the next line, if this one may end before it; else it stays,
                    // and hangs with the spaces. After a tab to a stop past the end that
                    // Word takes before mode 15, the line goes on to its next place to end.
                    if cursor.x.0 > right.0 + EPSILON && beyond.is_none() {
                        if let Some((end, hyphen, squeeze)) = candidate {
                            return wrap(end, hyphen, overflow, hanging_tab, beyond, squeeze);
                        }
                        hanging_tab.get_or_insert(index);
                    } else if past_end == PastEnd::Wrap
                        && shown
                        && self.start_stop_past(cursor.x, right)
                    {
                        // Word 2013 and later end the line before a tab to a start stop
                        // past its end, even where UAX #14 lets no line end, and the tab
                        // starts the next line (`E-tab-margin`, cases 1, 2 and 4 to 8:
                        // after "before", after "(" and between two tabs).
                        return wrap(index, false, overflow, hanging_tab, beyond, held(&cursor));
                    }
                    let from = cursor.x;
                    let rule = if *item >= label_end {
                        past_end
                    } else {
                        PastEnd::Reach
                    };
                    cursor.tab(&self.tabs, right, rule, &self.objects);
                    if from.0 <= right.0 + EPSILON && cursor.x.0 > right.0 + EPSILON {
                        beyond.get_or_insert(index);
                    }
                    shown |= *item >= label_end;
                }
                UnitKind::Glyphs { text, .. } if is_space(self.itemized, text) => {
                    cursor.space(unit.width, !self.in_label(&unit));
                    word += unit.width.0;
                }
                kind => {
                    let what = self.decimal_char(kind);
                    let x = cursor.peek(unit.width, what);
                    // What does not show fits wherever the line has got to; characters
                    // condensed to no width and drawn characters with no advance show,
                    // and must start before the end.
                    let over = shows(self.itemized, &unit)
                        && x.0 > right.0 + EPSILON + reach(&cursor, word + unit.width.0)
                        && beyond.is_none();
                    if over {
                        // The line ends at its last place to end, if it has one (after
                        // spaces at its start, too), else before the unit that does not
                        // fit, between two clusters; a unit alone on its line that does
                        // not fit stays there, reported.
                        if let Some((end, hyphen, squeeze)) = candidate {
                            return wrap(end, hyphen, overflow, hanging_tab, beyond, squeeze);
                        }
                        // A part of a line beside floating objects with no place to end
                        // before what does not fit, which is then the word or the inline
                        // object that would start it, stays empty, without what takes no
                        // room before that, such as an anchor: the line goes on in the next
                        // part, or below the object, so that a word is not cut
                        // (`E-wrap-parts` case 01; the Word sweep of floating objects, rule
                        // b.4; for an inline object a hypothesis, #662).
                        if self.room.is_some() {
                            return wrap(start, false, false, None, None, 0.0);
                        }
                        if cursor.has_content {
                            return wrap(
                                index,
                                false,
                                overflow,
                                hanging_tab,
                                beyond,
                                held(&cursor),
                            );
                        }
                        self.report_overflow(kind);
                        overflow = true;
                    }
                    shown |= shows(self.itemized, &unit) && unit.kind.item() >= label_end;
                    cursor.add(unit.width, what);
                    word += unit.width.0;
                }
            }
            if unit.kind.item() < label_end {
                own = cursor.x;
            }
            index += 1;
            // A floating object takes no room in the text: the place to break at it is the
            // one after the unit before it, weighed there (#476). A line that may end right
            // before it ends after it instead, with that place's soft hyphen, so that it
            // stays on the line before a wrap.
            if unit.range.is_empty() {
                if let Some((end, hyphen, squeeze)) =
                    candidate.filter(|&(end, _, _)| end + 1 == index)
                {
                    candidate = Some((end + 1, hyphen, squeeze));
                }
                continue;
            }
            let at = unit.range.end;
            match self.breaks.at(at) {
                Some(Opportunity::Allowed) if index < self.units.len() => {
                    let hyphen = self.ends_in_soft_hyphen(index - 1);
                    if let Some(tab) = beyond {
                        // The text after the tab, to the next place the line may end,
                        // stays on the line wherever it reaches: Word's renders of
                        // `E-tab-margin-alone-12` and `-14` keep the one word after it.
                        // Hypotheses until a Word render: that the line ends at that place,
                        // and not at a soft hyphen in the text after the tab; and that it
                        // keeps the text before the tab, though it could end before it (in
                        // the renders "before" is a paragraph of its own).
                        if index > tab + 1 && !hyphen {
                            return wrap(
                                index,
                                false,
                                overflow,
                                hanging_tab,
                                beyond,
                                held(&cursor),
                            );
                        }
                    } else {
                        // A line that ends at a soft hyphen draws the hyphen, which ends
                        // its last word.
                        let fits = !hyphen || {
                            let width = self.hyphen_width(index - 1).0;
                            cursor.x.0 + width <= right.0 + EPSILON + reach(&cursor, word + width)
                        };
                        if fits {
                            candidate = Some((index, hyphen, held(&cursor)));
                            word = cursor.last_spaces;
                        }
                    }
                }
                Some(Opportunity::Mandatory) if index < self.units.len() => {
                    // The floating objects at the break stay on the line it ends, as Word
                    // gives them no line of their own (#476): a line shape that ends
                    // "Sinceramente," in Word's render of `form-cfpb-credit-form-c3-es`.
                    // After them, the paragraph may end.
                    while self
                        .units
                        .get(index)
                        .is_some_and(|next| next.range.is_empty())
                    {
                        index += 1;
                    }
                    if index < self.units.len() {
                        return Fit {
                            end: index,
                            end_kind: LineEnd::Break,
                            hyphen: false,
                            overflow,
                            hanging_tab,
                            beyond: beyond.is_some(),
                            squeeze: held(&cursor),
                        };
                    }
                }
                _ => {}
            }
        }
        Fit {
            end: self.units.len(),
            end_kind: LineEnd::Paragraph,
            hyphen: false,
            overflow,
            hanging_tab,
            beyond: beyond.is_some(),
            squeeze: held(&cursor),
        }
    }

    /// The item after those of the list label and its suffix. No render shows a label's
    /// tab past the end, so in every mode the line does not end before it, and it takes no
    /// stop past the end but reaches the end ([`PastEnd::Reach`]): a hypothesis until a
    /// Word render.
    fn label_end(&self) -> usize {
        self.itemized.label.map_or(0, |label| label.with_suffix)
    }

    /// What a tab to a stop past the end of a line of the paragraph does. That table cells
    /// and text boxes follow the rule of mode 15 as the body does is a hypothesis until a
    /// Word render: the renders show body paragraphs only. Before mode 15, the stop Word
    /// takes past the end is past the margin (`E-tab-margin-alone-12`); a part of a line
    /// that ends at a floating object, short of the end the column and the paragraph's end
    /// indent give the line ([`Breaker::ends_at_object`]), takes no stop past it,
    /// and the tab reaches its end, so that the text after it goes on in the next part
    /// instead of over the object (#663): a hypothesis until Word renders it (#662). So does
    /// a tab to a stop over a floating object the line meets past its end, where it has no
    /// part that ends at the object ([`Breaker::objects_past_end`], #741).
    fn past_end(&self) -> PastEnd {
        if self.document.settings().compat_mode() >= CompatMode::Word2013 {
            PastEnd::Wrap
        } else if self.cell || self.in_box || self.ends_at_object() {
            PastEnd::Reach
        } else {
            PastEnd::Take
        }
    }

    /// The end the column and the paragraph's end indent give its lines, from the start
    /// edge of the column.
    fn indent_end(&self) -> f64 {
        self.width.0 - self.paragraph.props().indent().end().0
    }

    /// Whether the line's current part ends at a floating object, short of the end the
    /// column and the paragraph's end indent give the line.
    fn ends_at_object(&self) -> bool {
        let end = self.indent_end();
        self.room.is_some_and(|(_, to)| to.0 < end - EPSILON)
    }

    /// The absolute position tab that item `item` is, if it is one.
    fn position_tab(&self, item: usize) -> Option<PositionTab> {
        match self.itemized.items.get(item) {
            Some(Item::PositionTab(tab, _)) => Some(*tab),
            _ => None,
        }
    }

    /// Where the absolute position tab `tab` goes on a line that ends at `right`. No tab stop
    /// moves the place (ECMA-376 Part 1, §17.3.3.23; `E-ptab`, cases 06a and 06b), and the
    /// column of a table cell is its own (case 08).
    ///
    /// Word deviates from §17.3.3.23 where the paragraph has indents: it measures the place
    /// from the column's start edge, or from the start indent, up to the column's end edge for
    /// both bases, and a place past the end of the line is that end. With indents of 72 and
    /// 36 pt, a tab to the middle of the indents goes to the middle between the start indent
    /// and the margin, and the text after one to the end of the margins ends at the end indent
    /// (`E-ptab`, cases 02a and 02b). That pair of indents is all that shows the end indent not
    /// to count for the middle.
    ///
    /// Hypotheses until Word renders them (#785): with an end indent past the column's edge
    /// the place is the edge; the first line's indent does not count; the column of a text box
    /// is its own; in a section of several columns the edges are those of the column the line
    /// is in; and in the last part of a line beside floating objects a place past the part's
    /// end is its end. A place past the end of a part that another follows stays as it is,
    /// since that is where the text goes on to.
    fn position_stop(&self, tab: PositionTab, right: Pt) -> Stop {
        let from = match tab.base() {
            PositionTabBase::Margins => 0.0,
            PositionTabBase::Indents => self.paragraph.props().indent().start().0,
        };
        let to = self.width.0;
        let (place, kind) = match tab.alignment() {
            PositionTabAlignment::Start => (from, TabKind::Start),
            PositionTabAlignment::Center => ((from + to) / 2.0, TabKind::Center),
            PositionTabAlignment::End => (to, TabKind::End),
        };
        let place = if self.part_follows {
            place
        } else {
            place.min(right.0)
        };
        Stop {
            position: Pt(place),
            kind,
            leader: tab.leader(),
            automatic: false,
        }
    }

    /// The floating objects of `exclusions` that a line `height` high from `y` down the
    /// page meets past the end the column and the paragraph's end indent give it, each from
    /// its left edge to its right, distances included, from the start edge of the column,
    /// at `column` across the page. Before Word 2013, where the line has no part that ends
    /// at an object ([`Breaker::ends_at_object`]), a tab takes no start stop past its end
    /// that lies over one of them, but reaches the line's end, so that the text after it
    /// goes on the next line instead of over the object (#741), as in a part that ends at
    /// an object ([`PastEnd::Reach`]): a hypothesis until Word renders a stop over an
    /// object (#662). None where a tab takes no stop past the end: from Word 2013 on, in
    /// table cells and in text boxes.
    fn objects_past_end(
        &self,
        exclusions: &[wrap::Exclusion],
        column: f64,
        y: f64,
        height: f64,
    ) -> Vec<(Pt, Pt)> {
        if self.document.settings().compat_mode() >= CompatMode::Word2013
            || self.cell
            || self.in_box
        {
            return Vec::new();
        }
        let end = column + self.indent_end();
        exclusions
            .iter()
            .filter(|exclusion| exclusion.meets(y, y + height) && exclusion.right > end + EPSILON)
            .map(|exclusion| (Pt(exclusion.left - column), Pt(exclusion.right - column)))
            .collect()
    }

    /// Whether a tab at `x` goes to a start stop past `end`, the end of the line.
    fn start_stop_past(&self, x: Pt, end: Pt) -> bool {
        self.tabs
            .next(x)
            .is_some_and(|stop| stop.kind == TabKind::Start && stop.position.0 > end.0 + EPSILON)
    }

    /// What a unit holds, for a decimal tab before it.
    fn decimal_char(&self, kind: &UnitKind) -> DecimalChar {
        let UnitKind::Glyphs { text, .. } = kind else {
            return DecimalChar::Other;
        };
        let separator = self.document.settings().decimal_separator();
        let text = self.itemized.text.get(text.clone()).unwrap_or("");
        if text.contains(separator) {
            DecimalChar::Separator
        } else if !text.is_empty() && text.chars().all(|ch| ch.is_ascii_digit()) {
            DecimalChar::Digit
        } else {
            DecimalChar::Other
        }
    }

    /// Reports, once per paragraph, a unit wider than its whole line.
    fn report_overflow(&mut self, kind: &UnitKind) {
        if !self.overflow_reported {
            self.overflow_reported = true;
            let what = match kind {
                UnitKind::Object { .. } => "an inline object",
                _ => "a character",
            };
            self.fonts.report_once(
                ReportKind::Overflow,
                self.location,
                format!("{what} is wider than its line and reaches past its end"),
            );
        }
    }

    /// Whether unit `index` is the soft hyphen of a run.
    fn ends_in_soft_hyphen(&self, index: usize) -> bool {
        match self.units.get(index).map(|unit| &unit.kind) {
            Some(UnitKind::Glyphs { text, .. }) => {
                self.itemized.text.get(text.clone()) == Some("\u{00AD}")
            }
            _ => false,
        }
    }

    /// The width of the hyphen a line that ends at soft hyphen `index` draws.
    fn hyphen_width(&mut self, index: usize) -> Pt {
        let Some((item, run)) = self.hyphen(index) else {
            return Pt(0.0);
        };
        self.run_width(item, &run)
    }

    /// The hyphen drawn for soft hyphen `index`: item, and the hyphen shaped in its
    /// face and style.
    fn hyphen(&mut self, index: usize) -> Option<(usize, Arc<ShapedRun>)> {
        let item = self.units.get(index)?.kind.item();
        let itemized = self.itemized;
        let Some(Item::Text(run)) = itemized.items.get(item) else {
            return None;
        };
        let face = run.face?;
        // U+2010 when the face has it and can embed it, as Word draws it, else the
        // hyphen-minus.
        let hyphen = if self.fonts.has_glyph(face, '\u{2010}') {
            "\u{2010}"
        } else {
            "-"
        };
        Some((item, self.shape_alone(run, hyphen)?))
    }

    /// `text` shaped on its own in the face and style of `run`. What could not be shaped
    /// as the face asks is reported where a line draws it ([`report_drawn`]).
    ///
    /// [`report_drawn`]: Self::report_drawn
    fn shape_alone(&mut self, run: &TextRun, text: &str) -> Option<Arc<ShapedRun>> {
        let face = self.fonts.face(run.face?)?;
        let style = self
            .document
            .run_style(run.style)
            .cloned()
            .unwrap_or_default();
        Some(self.shaper.shape(&face, text, &request(run, &style)))
    }

    /// The width of all of `run`, shaped text of item `item` that is one cluster (the
    /// hyphen of a soft hyphen).
    fn run_width(&self, item: usize, run: &ShapedRun) -> Pt {
        let Some(scale) = self.scales.get(item).copied().flatten() else {
            return Pt(0.0);
        };
        let advance = design_advance(run, &(0..run.glyphs().len()));
        // One cluster, measured as `Piece::glyphs` draws it.
        Pt(advance as f64 * scale.per_unit + cluster_spacing(advance, scale))
    }

    /// The end of the line from unit `start` to before unit `end`, after shaping again
    /// the run a break cuts where its shaping depends on what follows. Returns the
    /// unit after the line's last, which shaping again can move.
    fn settle(&mut self, start: usize, end: usize, line_end: LineEnd) -> usize {
        self.splice = None;
        if line_end != LineEnd::Wrap || end <= start || end >= self.units.len() {
            return end;
        }
        let (Some(before), Some(after)) = (self.units.get(end - 1), self.units.get(end)) else {
            return end;
        };
        let (
            UnitKind::Glyphs { item, run, .. },
            UnitKind::Glyphs {
                item: next_item,
                run: next_run,
                glyphs,
                ..
            },
        ) = (&before.kind, &after.kind)
        else {
            return end;
        };
        if item != next_item
            || !Arc::ptr_eq(run, next_run)
            || !run
                .glyphs()
                .get(glyphs.start)
                .is_some_and(|glyph| glyph.unsafe_to_break)
        {
            return end;
        }
        let cut = match self.units.get(end).map(|unit| &unit.kind) {
            Some(UnitKind::Glyphs { text, .. }) => text.start,
            _ => return end,
        };
        self.reshape_around(start, (end, end + 1), cut)
            .unwrap_or(end)
    }

    /// Takes apart the cluster of unit `index`, which holds text on both sides of byte `at`
    /// of the break text, so that what comes before that is no longer in one unit with what
    /// follows. Returns the unit that then starts there.
    fn take_apart(&mut self, index: usize, at: usize) -> Option<usize> {
        let unit = self.units.get(index)?;
        let UnitKind::Glyphs { text, .. } = &unit.kind else {
            return None;
        };
        let cut = text.start + at.checked_sub(unit.range.start)?;
        self.reshape_around(0, (index + 1, index + 1), cut)
    }

    /// Shapes again only the piece around byte `cut` of the drawn text that cannot be shaped
    /// on its own, taken apart there: from the last unit from `start` to before `before`
    /// where a piece may start, to the first from `after` on where one may, at most a window
    /// of clusters on. Returns the unit that then starts at the cut.
    fn reshape_around(
        &mut self,
        start: usize,
        (before, after): (usize, usize),
        cut: usize,
    ) -> Option<usize> {
        let first = (start..before)
            .rev()
            .find(|&i| i == start || self.starts_piece(i))
            .unwrap_or(start);
        let mut last = after;
        while last < self.units.len() && last < after + RESHAPE_WINDOW && !self.starts_piece(last) {
            last += 1;
        }
        let glyphs_of = |unit: Option<&Unit>| match unit.map(|unit| &unit.kind) {
            Some(UnitKind::Glyphs { item, text, .. }) => Some((*item, text.clone())),
            _ => None,
        };
        let (item, head) = glyphs_of(self.units.get(first))?;
        let (_, tail) = glyphs_of(self.units.get(last.checked_sub(1)?))?;
        let left = self.reshape(item, head.start..cut)?;
        let right = self.reshape(item, cut..tail.end)?;
        let item_start = self.starts.get(item).copied().unwrap_or(0);
        let text_start = match self.itemized.items.get(item) {
            Some(Item::Text(run)) => run.range.start,
            _ => 0,
        };
        let offset = |text: usize| item_start + text - text_start;
        let left_units = self.clusters(item, &left, head.start..cut, offset(head.start));
        let right_units = self.clusters(item, &right, cut..tail.end, offset(cut));
        let new_end = first + left_units.len();
        let replacement: Vec<Unit> = left_units.into_iter().chain(right_units).collect();
        let len = replacement.len();
        let replaced: Vec<Unit> = self.units.splice(first..last, replacement).collect();
        self.splice = Some(Splice {
            first,
            len,
            replaced,
        });
        Some(new_end)
    }

    /// Whether unit `index` starts a piece that may be shaped on its own: it is not
    /// glyphs of the same run as the unit before it, or HarfRust marks its first glyph
    /// safe to break before.
    fn starts_piece(&self, index: usize) -> bool {
        let (Some(before), Some(unit)) = (
            index.checked_sub(1).and_then(|i| self.units.get(i)),
            self.units.get(index),
        ) else {
            return true;
        };
        match (&before.kind, &unit.kind) {
            (
                UnitKind::Glyphs {
                    item: a, run: ra, ..
                },
                UnitKind::Glyphs {
                    item: b,
                    run: rb,
                    glyphs,
                    ..
                },
            ) => {
                a != b
                    || !Arc::ptr_eq(ra, rb)
                    || !rb
                        .glyphs()
                        .get(glyphs.start)
                        .is_some_and(|glyph| glyph.unsafe_to_break)
            }
            _ => true,
        }
    }

    /// Bytes `text` of the drawn text of item `item`, shaped on their own.
    fn reshape(&mut self, item: usize, text: Range<usize>) -> Option<Arc<ShapedRun>> {
        let itemized = self.itemized;
        let Some(Item::Text(run)) = itemized.items.get(item) else {
            return None;
        };
        self.shape_alone(run, itemized.text.get(text)?)
    }

    /// The line from unit `start` to before unit `fit.end`, each piece where it goes, with
    /// a hyphen where the line ends at a soft hyphen that has room for one.
    fn place(&mut self, start: usize, fit: Fit, first: bool) -> Line {
        let end = fit.end;
        let (left, right) = self.edges(first);
        let mut cursor = Cursor::new(left);
        let mut pieces: Vec<Piece> = Vec::new();
        // Where the pieces after a pending tab start in `pieces`.
        let mut segment = 0;
        let mut content_end = left;
        // Where the content after a pending tab ends, from the tab's end, until the tab
        // is settled: spaces after it change the tab's width but are not content.
        let mut segment_content: Option<f64> = None;
        // Whether the spaces the line wraps at hang past the text after the pending tab.
        let mut hangs = false;
        let units: Vec<Unit> = self.units.get(start..end).unwrap_or(&[]).to_vec();
        // The spaces after the last piece of content hang past the end of the line, in
        // pieces of their own: those before the break that ends the line, and those
        // before what takes no room, such as soft hyphens, too. Characters that letter
        // spacing condenses to no width, and drawn characters with no advance, are
        // content still: they are drawn, so the spaces before them do not hang, and the
        // hyphen comes after them.
        // A tab that starts past the end hangs too.
        let hanging_tab = fit.hanging_tab.and_then(|tab| tab.checked_sub(start));
        let last_content = units
            .iter()
            .enumerate()
            .rposition(|(index, unit)| match unit.kind {
                UnitKind::Tab { .. } => hanging_tab.is_none_or(|tab| index < tab),
                UnitKind::Object { .. } => shows(self.itemized, unit),
                UnitKind::Glyphs { .. } => shows(self.itemized, unit) && !self.is_space_unit(unit),
                UnitKind::Break { .. } | UnitKind::Zero { .. } => false,
            })
            .map_or(0, |index| index + 1);
        for (index, unit) in units.iter().enumerate() {
            // The tab after a pending one settles it; the line's content then ends at this
            // tab's end, unless the tab hangs. So do the spaces a line wraps at after an
            // absolute position tab: they hang past its text, which ends at the place or is
            // centred on it without them (`E-ptab`, case 05b, for the end; for the middle a
            // hypothesis until a Word render, #785).
            if matches!(unit.kind, UnitKind::Tab { .. }) || (hangs && index == last_content) {
                if let (Some(origin), Some(offset)) = (
                    cursor.settle_into(&mut pieces, segment),
                    segment_content.take(),
                ) {
                    content_end = Pt(origin + offset);
                }
            }
            if let UnitKind::Tab { item } = unit.kind {
                let hanging = index >= last_content;
                let position_tab = self.position_tab(item);
                hangs = position_tab.is_some() && fit.end_kind == LineEnd::Wrap;
                let (x, width, leader) = if let Some(tab) = position_tab {
                    cursor.position_tab(self.position_stop(tab, right))
                } else {
                    let rule = if item >= self.label_end() {
                        self.past_end()
                    } else {
                        PastEnd::Reach
                    };
                    cursor.tab(&self.tabs, right, rule, &self.objects)
                };
                pieces.push(Piece {
                    x,
                    width,
                    kind: PieceKind::Tab { item, leader },
                    hanging,
                });
                segment = pieces.len();
                if !hanging {
                    content_end = cursor.x;
                }
                continue;
            }
            let content = index < last_content;
            // Before the pending tab is settled, a piece's place is its offset from
            // the tab's end.
            let x = cursor.pending.map_or(cursor.x, |pending| Pt(pending.text));
            if self.is_space_unit(unit) {
                cursor.space(unit.width, false);
            } else {
                let what = self.decimal_char(&unit.kind);
                cursor.add(unit.width, what);
            }
            if content {
                match cursor.pending {
                    Some(pending) => segment_content = Some(pending.text),
                    None => content_end = cursor.x,
                }
            }
            let scale = self
                .scales
                .get(unit.kind.item())
                .copied()
                .flatten()
                .unwrap_or_default();
            push_piece(&mut pieces, x, unit, !content, index != last_content, scale);
        }
        if let (Some(origin), Some(offset)) = (
            cursor.settle_into(&mut pieces, segment),
            segment_content.take(),
        ) {
            content_end = Pt(origin + offset);
        }
        // The hyphen of a line that ends at a soft hyphen, or at floating objects after one.
        let last_text = (start..end)
            .rev()
            .find(|&i| self.units.get(i).is_some_and(|unit| !unit.range.is_empty()));
        if let Some(last) = last_text.filter(|&last| fit.hyphen && self.ends_in_soft_hyphen(last)) {
            if let Some((item, run)) = self.hyphen(last) {
                let width = self.run_width(item, &run);
                let scale = self.scales.get(item).copied().flatten().unwrap_or_default();
                pieces.push(Piece {
                    x: content_end,
                    width,
                    kind: PieceKind::Hyphen { item, run, scale },
                    hanging: false,
                });
                content_end = Pt(content_end.0 + width.0);
            }
        }
        let range_start = self
            .units
            .get(start)
            .map_or(self.text.len(), |unit| unit.range.start);
        let range_end = units.last().map_or(range_start, |unit| unit.range.end);
        Line {
            pieces,
            range: range_start..range_end.max(range_start),
            start: left,
            end_edge: right,
            column: self.width,
            width: Pt(content_end.0 - left.0),
            ascent: Pt(0.0),
            descent: Pt(0.0),
            glyph_descent: Pt(0.0),
            natural_top: Pt(0.0),
            height: Pt(0.0),
            baseline: Pt(0.0),
            below_text: Pt(0.0),
            end: fit.end_kind,
            overflow: fit.overflow,
            above: Pt(0.0),
            parts: Vec::new(),
            objects: Vec::new(),
        }
    }

    /// Whether `unit` is part of the paragraph's list label or its suffix, which
    /// justification leaves as they are (design 7.3).
    fn in_label(&self, unit: &Unit) -> bool {
        self.itemized
            .label
            .is_some_and(|label| unit.kind.item() < label.with_suffix)
    }

    /// Whether `unit` is a space that may hang at the end of a line.
    fn is_space_unit(&self, unit: &Unit) -> bool {
        matches!(&unit.kind, UnitKind::Glyphs { text, .. } if is_space(self.itemized, text))
    }

    /// Aligns `line`: centred, at the end, or justified by widening its spaces (every
    /// line but the `last`, and a line that ends in a line break unless the document
    /// says otherwise) or by spacing out every cluster (every line).
    fn align(&mut self, line: &mut Line, last: bool) {
        let room = line.end_edge.0 - line.start.0 - line.width.0;
        let alignment = self.paragraph.props().alignment();
        // A justified line that holds its last word by narrowing its spaces narrows
        // them, whichever line it is, from Word 2013 on (`Breaker::fit`); one that is too
        // wide for want of a place to end, or that a tab to a stop past its end takes past
        // it before mode 15, stays as it is.
        if room < -EPSILON
            && alignment == Alignment::Both
            && !line.overflow
            && self.document.settings().compat_mode() >= CompatMode::Word2013
        {
            self.stretch(line, room, Stretch::Spaces);
            return;
        }
        if room <= 0.0 {
            return;
        }
        // The text at an absolute position tab to the middle or the end stays at its place in
        // a centred paragraph (`E-ptab`, case 07a), and in an end-aligned one, which is a
        // hypothesis until a Word render (#785). After one to the start alone the line moves
        // as it does after any tab: in LibreOffice's test document `ptab.docx`, which Word
        // saved, such a tab stands before the page number of an end-aligned footer, and the
        // box anchored behind the number is at the end margin.
        let aligns = |piece: &Piece| {
            let PieceKind::Tab { item, .. } = piece.kind else {
                return false;
            };
            self.position_tab(item)
                .is_some_and(|tab| tab.alignment() != PositionTabAlignment::Start)
        };
        if matches!(alignment, Alignment::Center | Alignment::End) && line.pieces.iter().any(aligns)
        {
            return;
        }
        let expand_break = !self
            .document
            .settings()
            .has_compat_flag(&CompatFlag::DoNotExpandShiftReturn);
        match alignment {
            Alignment::Start => {}
            Alignment::Center => shift(line, Pt(room / 2.0)),
            Alignment::End => shift(line, Pt(room)),
            Alignment::Both => {
                let justified = match line.end {
                    LineEnd::Wrap => !last,
                    LineEnd::Break => expand_break,
                    LineEnd::PageBreak | LineEnd::ColumnBreak | LineEnd::Paragraph => false,
                };
                if justified {
                    self.stretch(line, room, Stretch::Spaces);
                }
            }
            Alignment::Distribute => self.stretch(line, room, Stretch::Clusters),
        }
    }

    /// Spreads `room` over the spaces or the clusters of `line` after its last tab that
    /// does not hang, leaving out the spaces that hang at its end; distributed text gets
    /// nothing after its last cluster.
    fn stretch(&self, line: &mut Line, room: f64, how: Stretch) {
        let from = line
            .pieces
            .iter()
            .rposition(|piece| matches!(piece.kind, PieceKind::Tab { .. }) && !piece.hanging)
            .map_or(0, |tab| tab + 1);
        // The stretched pieces, and how many places each widens.
        let mut counts: Vec<(usize, usize)> = Vec::new();
        for (index, piece) in line.pieces.iter().enumerate().skip(from) {
            if piece.hanging {
                break;
            }
            if let PieceKind::Text {
                item,
                text,
                run,
                glyphs,
                ..
            } = &piece.kind
            {
                // A list label is never stretched (design 7.3).
                if self
                    .itemized
                    .label
                    .is_some_and(|label| *item < label.with_suffix)
                {
                    continue;
                }
                let count = match how {
                    Stretch::Spaces => stretchable_spaces(self.itemized, text),
                    Stretch::Clusters => clusters(run, glyphs),
                };
                counts.push((index, count));
            }
        }
        let mut total: usize = counts.iter().map(|&(_, count)| count).sum();
        if how == Stretch::Clusters {
            total = total.saturating_sub(1);
        }
        if total == 0 {
            return;
        }
        let extra = room / total as f64;
        let last_stretched = counts.last().map(|&(index, _)| index);
        // How many places each piece widens, by its index.
        let mut by_piece: Vec<Option<usize>> = vec![None; line.pieces.len()];
        for &(index, count) in &counts {
            if let Some(slot) = by_piece.get_mut(index) {
                *slot = Some(count);
            }
        }
        let mut moved = 0.0;
        for (index, piece) in line.pieces.iter_mut().enumerate().skip(from) {
            piece.x = Pt(piece.x.0 + moved);
            let Some(count) = by_piece.get(index).copied().flatten() else {
                continue;
            };
            let PieceKind::Text {
                space_extra,
                cluster_extra,
                last_extra,
                ..
            } = &mut piece.kind
            else {
                continue;
            };
            let places = match how {
                Stretch::Spaces => {
                    *space_extra = Pt(extra);
                    count
                }
                Stretch::Clusters => {
                    *cluster_extra = Pt(extra);
                    if Some(index) == last_stretched {
                        *last_extra = false;
                        count.saturating_sub(1)
                    } else {
                        count
                    }
                }
            };
            let added = places as f64 * extra;
            piece.width = Pt(piece.width.0 + added);
            moved += added;
        }
        line.width = Pt(line.width.0 + moved);
    }

    /// Sets the height and baseline of `line`, the `last` of its paragraph or not.
    fn set_height(&mut self, line: &mut Line, last: bool) {
        let no_leading = self
            .document
            .settings()
            .has_compat_flag(&CompatFlag::NoLeading);
        let mut extent = Extent::default();
        let mut text = false;
        let mut label = false;
        // The metrics of the runs that hold the line's inline objects, and where the objects
        // stand in a line of them alone that is taller than they are.
        let mut objects = Vec::new();
        let mut stand = Stand::Bottom;
        let mut breaks = Vec::new();
        // Those of the list label's pieces, with their descent.
        let mut labels = Vec::new();
        // The list label and its suffix add no descent to the line: a 20 pt label on 11 pt
        // text makes a line of 21.96 pt, the ascent of 20 pt Calibri and the descent of
        // 11 pt, whether the label takes its size from its level (`E-list-label-height`,
        // cases 1 and 2) or from the paragraph mark (case 3; #309), and a bullet of the
        // symbol font (Noto Sans's metrics) over Liberation Sans text keeps the text's
        // descent (`E-symbol-font`, cases 21 and 22). Its leading counts: a 10 pt bullet of
        // Liberation Sans over 9 pt text in it makes lines of 11.287 pt, which Word's lines
        // 11.28 pt apart in `cv-en-sidebar` round to (without the leading, 11.254 pt), as the
        // rule that puts each run's leading on its own ascent gives too (#657). The label is
        // not the line's text, so a line of a label alone takes the height an empty line
        // takes, its break's or else the paragraph mark's; a line of a label and an inline
        // picture takes what a line of the picture alone takes, raised in mode 15 to the
        // label's ascent and leading where they reach higher, and before to its whole line,
        // the descent too (`E-label-picture-line` and `-14`: labels of 11, 12 and 20 pt
        // beside pictures of 5 to 20 pt; for a text box, and for the height of a line of a
        // label alone, hypotheses until a Word render).
        let label_end = self.label_end();
        let no_descent = |metrics: LineMetrics| LineMetrics {
            descent: Pt(0.0),
            ..metrics
        };
        for piece in &line.pieces {
            match &piece.kind {
                // Soft hyphens of a run of another size make the line no taller, nor
                // does the hyphen drawn for a soft hyphen (E-soft-hyphen-font: Noto Sans
                // 20 pt among Calibri 11 pt, lines 13.44 pt apart). A soft hyphen of its
                // letters' run draws its hyphen as tall as they are.
                PieceKind::Hyphen { .. } => {}
                PieceKind::Text { text: drawn, .. } if self.soft_hyphens_only(drawn) => {}
                PieceKind::Text { item, .. } if *item < label_end => {
                    label = true;
                    let metrics = self.text_metrics(*item);
                    labels.push(metrics);
                    let glyphs = self.glyph_descent(*item);
                    extent.place(no_descent(metrics), self.position(*item), glyphs);
                }
                PieceKind::Text { item, .. } => {
                    text = true;
                    let metrics = self.text_metrics(*item);
                    let glyphs = self.glyph_descent(*item);
                    extent.add(metrics, self.position(*item), glyphs);
                }
                // A tab gives its line no height of its own, whatever its font and size, with a
                // leader or without one, and a line of tabs alone is as tall as an empty line
                // (`E-tab-line-height.docx`, cases 01 to 15, in mode 15; #687, #801; the same
                // in the other modes, and of an absolute position tab, is a hypothesis until
                // a Word render, #785). The dots of a leader still count for how far down the
                // line draws. A tab of the list label keeps the label's height, which has the
                // same font: a hypothesis until a Word render.
                PieceKind::Tab { item, leader } => {
                    let style = item_style(self.itemized, *item)
                        .filter(|&style| !self.style_is_symbol(style));
                    if let Some(style) = style {
                        if *item < label_end {
                            label = true;
                            let metrics = self.style_metrics(style);
                            labels.push(metrics);
                            extent.place(no_descent(metrics), Pt(0.0), f64::NEG_INFINITY);
                        }
                        // The glyphs of a leader are raised with the tab's text.
                        if *leader != TabLeader::None {
                            let glyphs = self.leader_descent(style);
                            extent.glyphs = extent.glyphs.max(glyphs);
                        }
                    }
                }
                // A break counts only on a line without text (below).
                PieceKind::Break { item } => {
                    if let Some(style) = item_style(self.itemized, *item) {
                        breaks.push(self.style_metrics(style));
                    }
                }
                PieceKind::Object { item, height } => {
                    if let Some(height) = height {
                        stand = stand.max(self.object_stand(*item));
                        let style = self.object_style(*item);
                        objects.push(self.style_metrics(style));
                        extent.raise(height.0);
                    } else if let Some(style) = item_style(self.itemized, *item) {
                        // The mark of a note's reference, whose number is text of its own,
                        // or a note separator's rule, which is above the baseline.
                        let metrics = self.style_metrics(style);
                        extent.add_undrawn(metrics);
                    }
                }
            }
        }
        if !text {
            for &metrics in &labels {
                extent.grow(no_descent(metrics));
            }
        }
        // A line of text, or of an inline picture or text box, is as tall as what it
        // holds: Word gives neither the paragraph mark nor the run of a break that ends
        // the line a height of their own there, however large they are (E-smallcaps-15's
        // reference: a Calibri 11 pt break and mark next to 9 pt text;
        // contract-usds-statement-of-objectives: a 12 pt title with a 20 pt mark, under a
        // picture whose line ends where Word's does; E-textbox-spacing: lines of inline
        // text boxes). So it is in table cells, in the body and in a header, in modes 14
        // and 15 alike (E-cell-mark-height and -14: 9 pt text with marks and breaks of 11
        // and 20 pt); in modes 11 and 12 too, and on a line of text with an inline picture
        // or text box in a cell, hypotheses until Word renders them. A line with none of
        // them has the height of its break, and the last line of a paragraph that of the
        // mark too, such as an empty line. Before mode 15 a line of pictures alone is no
        // lower than those two (below).
        if !text && objects.is_empty() {
            let broken = !breaks.is_empty();
            for &metrics in &breaks {
                extent.add_undrawn(metrics);
            }
            if last || extent.empty || (label && !broken) {
                let metrics = self.style_metrics(self.paragraph.mark());
                extent.add_undrawn(metrics);
            }
        }
        // A line of inline objects alone is as tall as the tallest of them, and in mode 15 no
        // lower than an empty line in the font of the run that holds them: Word's reference of
        // E-object-line-height gives pictures of 1 to 12.6 pt the 12.65 pt of Liberation Sans
        // 11 pt, and those of 13 pt and more their own height; that of E-cell-mark-height-picture
        // gives pictures of 20 pt in runs of 11 pt their own height beside marks of 9, 11 and
        // 20 pt, whose empty line is 23 pt, in the body and in a cell (#729). With
        // `w:noLeading` in the modes that read it the empty line has no leading
        // (E-object-line-height-noleading-14, #684).
        //
        // In mode 14 the runs of the pictures add nothing. The empty line is that of the
        // paragraph mark, on the paragraph's last line only: a 12 pt picture in a run of 36 pt
        // before a mark of 11 pt makes a line of 12.65 pt, one in a run of 11 pt before a mark
        // of 36 pt one of 41.4 pt (E-line-multiple-mixed-14, cases 5 and 6), and pictures of 5
        // and 10 pt that wrap a first line of 5 and 10 pt (E-label-picture-line-14, cases 37
        // and 39). A line that a break ends has the break's empty line (cases 38, 40 and 42),
        // and one with a list label the label's whole line: 13.8 pt for 12 pt and 23 pt for
        // 20 pt (cases 7 to 18 and 25 to 36). Hypotheses until a Word render: that modes 11
        // and 12 do the same (E-line-multiple-picture-11 and -12 have runs and marks of one
        // font), and lines with a DrawingML text box; that a line with one of the other
        // objects below keeps the rule of mode 15; that a break counts in its own font where
        // that is not the mark's; and that multiple line spacing grows the label's line, and
        // adds nothing to a line that wraps without a label.
        //
        // In mode 15 the run of a picture gives a line of text its empty line as the least
        // height too, the room it adds above the text: a picture of 8 or 20 pt in a run of
        // 28 pt beside 11 pt text makes lines of 64.4 pt at 2 lines, twice that run's empty
        // line of 32.2 pt, and one of 40 pt a line of 42.3 pt, the picture and the text's
        // descent, and of 74.4 pt at 2 lines (family 3 of the Word sweep,
        // tests/corpus/word-sweep/S3.json; E-line-multiple-mixed, cases 8, 22 and 36). In mode 14 the run adds nothing to such
        // a tall picture's line (E-line-multiple-mixed-14, cases 22 and 36); that it adds
        // nothing beside a low picture either, and nothing in modes 11 and 12, are hypotheses
        // until a Word render.
        //
        // In a line of at least a height no empty line counts: it is as tall as the taller of
        // the minimum and the picture, which stands at its bottom. A picture of 8 pt in a run
        // of 11 pt makes lines of 8, 12 and 20 pt with minimums of 6, 12 and 20 pt (family 3
        // of the Word sweep, in mode 15; in mode 14 it has a minimum of 40 pt alone).
        // Hypotheses until a Word render: that so it is in the older modes with a lower
        // minimum, beside text in a smaller font than the picture's run, and for a DrawingML
        // text box, and that a list label counts there as in a single line.
        //
        // Pictures stand at the bottom of that line, which is its baseline: nothing of the line
        // is below them, and the room they leave is above them (#802). Word draws pictures of
        // 1 to 12.6 pt there in E-object-line-height, its twin in mode 14 and the two with
        // `w:noLeading`. So it does where several share a line, and where a break or the next
        // picture ends it, and a list label beside a picture stands on the same baseline
        // (E-label-picture-line and its twin in mode 14). Under multiple line spacing the
        // bottom is that of the empty line, above the room the spacing adds
        // (E-line-multiple-picture, modes 11 to 15). A DrawingML text box goes there too: shown
        // for boxes that end between the ascent and the leading of 40 pt text
        // (E-line-gap-object, cases 60 and 67), a hypothesis for lower ones.
        //
        // Other objects do not. An inline VML text box stands at the line's top, whether it
        // ends between the ascent and the empty line (E-line-gap-object, cases 62 and 69) or
        // above the ascent, such as a box of 16 pt in a run of 20 pt (S3-0892 of the Word
        // sweep, a case held out, whose numbers S3.json leaves out), and a line of 0 pt and a horizontal rule of 1.5 pt stand on the baseline
        // of the empty line (E-cut-lines-shapes). Beside text every object stands on the
        // text's baseline.
        //
        // Hypotheses until a Word render: that a line or rule taller than the ascent stands at
        // the line's top, that one of these objects keeps the pictures of its line from the
        // bottom, and a line or rule a VML text box from the top, that its run adds nothing
        // beside text, and that its empty line counts in lines of at least a height.
        let mut least: f64 = 0.0;
        let spacing = self.line_spacing();
        let mut empty_lines = Vec::new();
        if stand != Stand::Bottom {
            if !text {
                empty_lines = objects;
            }
        } else if !objects.is_empty() {
            let older = self.document.settings().compat_mode() < CompatMode::Word2013;
            if matches!(spacing, LineSpacing::AtLeast(_)) {
                // No empty line counts.
            } else if !older {
                empty_lines = objects;
            } else if !text {
                empty_lines = breaks;
                empty_lines.extend(last.then(|| self.style_metrics(self.paragraph.mark())));
            }
            if older && !text {
                empty_lines.extend(labels);
            }
        }
        for metrics in empty_lines {
            let leading = if no_leading { 0.0 } else { metrics.leading.0 };
            least = least.max(metrics.ascent.0 + metrics.descent.0 + leading);
            if stand == Stand::Baseline && extent.objects <= metrics.ascent.0 {
                extent.add_undrawn(metrics);
            }
        }
        let (mut top, text_top, level_top) = if no_leading {
            (extent.ascent, extent.letters, extent.level_ascent)
        } else {
            (extent.top(), extent.top, extent.level_top)
        };
        // The text's part of the line, or the empty line of its pictures' runs where that is
        // taller, which lines closer than single take their share of.
        let text_part = least.max(text_top + extent.descent);
        let lacking = (least - top - extent.descent).max(0.0);
        if stand == Stand::Bottom {
            top += lacking;
        } else {
            extent.descent += lacking;
        }
        let natural = top + extent.descent;
        let (height, baseline, below_text) = match spacing {
            // The room multiple lines add goes below the text, and at the foot of a page
            // it may reach past the bottom of the body: Word keeps the last of the four
            // lines spaced 3 on page 1 of E-line-multiple, whose text fits, its shading
            // reaching 3.8 pt below the bottom margin. That document is in compatibility
            // mode 15; that older modes do the same is a hypothesis until a Word render.
            //
            // The room is that of the line's fonts, whatever makes the line taller: a picture,
            // of 71.05 pt alone in form-gsa-dira-dias-template, in a run of Calibri 10 pt and
            // spaced 1.15, whose line is 1.9 pt taller than single in Word, 0.15 of that font's
            // empty line of 12.2 pt being 1.83 (#795), or beside text
            // (E-line-multiple-picture), or text lowered by 14 pt, to whose line of 16.3 pt
            // Word adds at 2 lines the 12.65 pt of its font (E-line-multiple-mixed and -14,
            // cases 24, 25, 27, 28, 38, 39, 41 and 42; #922). An empty line that counts above
            // counts here too. Hypotheses until a Word render: that so it is with raised text
            // and in modes 11 and 12.
            //
            // A list label beside text has no part in the room. In form-gsa-pacs-series-form
            // (mode 15) Symbol bullets raise the lines of 12 pt Times New Roman text 1.15 apart
            // by 0.84 to 0.97 pt, and the line after each stands 15.71 to 15.87 pt lower, the
            // 15.87 pt of the text's font alone, where the bullet would make it 16.00; the list
            // on page 4 of contract-hhs-teaming-agreement (mode 14) shows the same. On a line
            // without text the label counts, a hypothesis until a Word render.
            LineSpacing::Multiple(factor) if factor >= 1.0 => {
                let fonts = least.max(level_top + extent.level_descent);
                let room = fonts * (factor - 1.0);
                (natural + room, top, room)
            }
            // Lines closer than single are scaled whole: the text keeps its place in
            // the line (E-line-multiple, 0.5 and 0.83 lines). A line that a picture makes
            // taller than its text loses what the text's part loses (E-line-multiple-picture,
            // 0.8 lines). That raised and lowered text is scaled with its shift, and a list
            // label taller than the text beside it with the line, are hypotheses until a Word
            // render.
            LineSpacing::Multiple(factor) => {
                let lost = 1.0 - factor;
                let height = natural - text_part * lost;
                (height, height - extent.descent * factor, 0.0)
            }
            LineSpacing::Exact(height) => (height.0, height.0 * EXACT_BASELINE, 0.0),
            // The room the minimum adds goes above the text (E-line-at-least).
            LineSpacing::AtLeast(minimum) => {
                let height = natural.max(minimum.0);
                (height, height - natural + top, 0.0)
            }
        };
        line.ascent = Pt(extent.ascent);
        line.descent = Pt(extent.descent);
        line.glyph_descent = Pt(if extent.glyphs.is_finite() {
            extent.glyphs
        } else {
            extent.descent
        });
        line.natural_top = Pt(top);
        line.height = Pt(height);
        line.baseline = Pt(baseline);
        line.below_text = Pt(below_text);
    }

    /// The paragraph's line spacing, with the values Word has no meaning for taken as
    /// single lines and reported.
    fn line_spacing(&mut self) -> LineSpacing {
        let spacing = self.paragraph.props().spacing().line();
        let degenerate = match spacing {
            LineSpacing::Multiple(factor) => factor <= 0.0,
            LineSpacing::Exact(height) => height.0 <= 0.0,
            LineSpacing::AtLeast(_) => false,
        };
        if degenerate {
            self.fonts.report_once(
                ReportKind::ValueClamped,
                self.location,
                format!(
                    "line spacing {} has no height; the lines are single",
                    describe(spacing)
                ),
            );
            return LineSpacing::Multiple(1.0);
        }
        spacing
    }

    /// Whether bytes `drawn` of the drawn text are nothing but soft hyphens.
    fn soft_hyphens_only(&self, drawn: &Range<usize>) -> bool {
        self.itemized
            .text
            .get(drawn.clone())
            .is_some_and(|text| !text.is_empty() && text.chars().all(|ch| ch == '\u{00AD}'))
    }

    /// The vertical metrics of text item `item` ([`TextRun::line_metrics`]).
    fn text_metrics(&mut self, item: usize) -> LineMetrics {
        let Some(Item::Text(run)) = self.itemized.items.get(item) else {
            return no_font(Pt(10.0));
        };
        let face = run.face.and_then(|id| self.fonts.face(id));
        run.line_metrics(face.as_deref())
    }

    /// How far the glyphs of text item `item` reach below the line's baseline: the descent
    /// of its face at the size it is drawn at, less the rise it is drawn with
    /// (`display::rise_at`). A subscript's comes to that of its full size, but for the half
    /// points its drop is rounded to, or to less where its font's own offset ends the drop
    /// before: 12 pt in Noto Sans at 48 pt, whose descent at that size is 14.06 pt.
    fn glyph_descent(&mut self, item: usize) -> f64 {
        let Some(Item::Text(run)) = self.itemized.items.get(item) else {
            return 0.0;
        };
        let style = self
            .document
            .run_style(run.style)
            .cloned()
            .unwrap_or_default();
        let face = run.face.and_then(|id| self.fonts.face(id));
        drawn_descent(
            &style,
            text_metrics(face.as_deref(), run.cell, run.line_height, run.size),
            face.as_deref(),
            run.formatted_size,
        )
    }

    /// How far the glyphs of the leader of a tab in run style `id` reach below the line's
    /// baseline, as [`glyph_descent`](Self::glyph_descent) gives it for text of that style.
    fn leader_descent(&mut self, id: RunStyleId) -> f64 {
        let style = self.document.run_style(id).cloned().unwrap_or_default();
        let (face, formatted, choice) = self.style_face(id);
        let drawn = drawn_size(
            &style,
            formatted,
            false,
            face.as_deref().map(ShapingFace::face),
        );
        let metrics = text_metrics(face.as_deref(), choice.cell, choice.line_height, drawn);
        drawn_descent(&style, metrics, face.as_deref(), formatted)
    }

    /// How far text item `item` is raised (positive) or lowered by its position
    /// (`w:position`), which moves the line's top or bottom with it. The rise of a
    /// superscript and the drop of a subscript do not: the line keeps the height of
    /// their full size (a hypothesis, like their size).
    fn position(&self, item: usize) -> Pt {
        let Some(Item::Text(run)) = self.itemized.items.get(item) else {
            return Pt(0.0);
        };
        self.document
            .run_style(run.style)
            .map_or(Pt(0.0), |style| style.position())
    }

    /// The vertical metrics of text in run style `id`, in the face of its first font.
    fn style_metrics(&mut self, id: RunStyleId) -> LineMetrics {
        let (face, size, choice) = self.style_face(id);
        text_metrics(face.as_deref(), choice.cell, choice.line_height, size)
    }

    /// The style of the run that holds the inline object `item`, or the paragraph mark's
    /// where the IR names none.
    fn object_style(&self, item: usize) -> RunStyleId {
        self.inline_object(item)
            .and_then(InlineObject::style)
            .unwrap_or(self.paragraph.mark())
    }

    /// The inline object `item`.
    fn inline_object(&self, item: usize) -> Option<&InlineObject> {
        let Some(Item::Object(path)) = self.itemized.items.get(item) else {
            return None;
        };
        match inline_at(self.paragraph.inlines(), path) {
            Some(Inline::Object(object)) => Some(object),
            _ => None,
        }
    }

    /// Where the inline object `item` stands in a line without text that is taller than the
    /// object.
    fn object_stand(&self, item: usize) -> Stand {
        let Some(object) = self.inline_object(item) else {
            return Stand::Bottom;
        };
        match object.content() {
            ObjectContent::Shape(_) => Stand::Baseline,
            // A VML text box, which the IR tells apart as the one Word raises by the space
            // before its paragraph.
            ObjectContent::TextBox(_) if object.raised_by_space_before() => Stand::Top,
            ObjectContent::TextBox(_) | ObjectContent::Picture(_) => Stand::Bottom,
        }
    }

    /// Whether the font of run style `id` is a symbol font.
    fn style_is_symbol(&mut self, id: RunStyleId) -> bool {
        // A symbol font that is not installed is one too, as itemizing takes it: Symbol or
        // Wingdings, whose codes another font draws.
        let style = self.document.run_style(id).cloned().unwrap_or_default();
        let family = if style.complex_script() || style.rtl() {
            style.fonts().complex_script()
        } else {
            style.fonts().ascii()
        };
        crate::symbol::SymbolFont::of(family).is_some()
            || self
                .style_face(id)
                .0
                .is_some_and(|face| face.face().is_symbol())
    }

    /// The face of run style `id`, chosen as for its text, its size, and what else was chosen
    /// with the face.
    fn style_face(&mut self, id: RunStyleId) -> (Option<Arc<ShapingFace>>, Pt, Choice) {
        let style = self.document.run_style(id).cloned().unwrap_or_default();
        let complex = style.complex_script() || style.rtl();
        let (family, size, bold, italic) = if complex {
            (
                style.fonts().complex_script(),
                style.size_complex_script(),
                style.bold_complex_script(),
                style.italic_complex_script(),
            )
        } else {
            (
                style.fonts().ascii(),
                style.size(),
                style.bold(),
                style.italic(),
            )
        };
        let choice = self.fonts.choose(family, bold, italic);
        let face = choice.face.and_then(|id| self.fonts.face(id));
        (face, size, choice)
    }
}

/// How far glyphs of `style` and `face` reach below the baseline of their line: the descent
/// of `metrics`, those of the text at the size it is drawn at, less their rise, which goes by
/// `formatted`, the size their formatting gives.
fn drawn_descent(
    style: &RunStyle,
    metrics: LineMetrics,
    face: Option<&ShapingFace>,
    formatted: Pt,
) -> f64 {
    metrics.descent.0 - rise_at(style, formatted, face)
}

/// Line spacing in words, for the report.
fn describe(spacing: LineSpacing) -> String {
    match spacing {
        LineSpacing::Multiple(factor) => format!("of {factor} lines"),
        LineSpacing::Exact(height) => format!("of exactly {} pt", height.0),
        LineSpacing::AtLeast(height) => format!("of at least {} pt", height.0),
    }
}

/// What justification spreads the room over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stretch {
    Spaces,
    Clusters,
}

/// What a unit after a decimal tab holds, which decides where the text aligns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecimalChar {
    Separator,
    Digit,
    Other,
}

/// Where inline objects stand in a line without text that is taller than they are
/// ([`Breaker::set_height`]); of a line's objects the one that stands last here decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Stand {
    /// At the line's bottom: pictures and DrawingML text boxes.
    Bottom,
    /// At the line's top: VML text boxes.
    Top,
    /// On the baseline of an empty line, or at the line's top where they are taller than its
    /// ascent: lines and horizontal rules.
    Baseline,
}

/// The height a line's text reaches above and below its baseline, and the room its
/// leading takes above that.
#[derive(Clone, Copy, Debug)]
struct Extent {
    ascent: f64,
    /// The highest ascent of the text, without the inline objects.
    letters: f64,
    descent: f64,
    /// The highest of each run's ascent with its own leading on top: the leading of a
    /// run in a font of short ascent adds nothing to a line that a taller font sets
    /// (`E-bold-italic-missing`: Calibri 11 pt beside Liberation Sans 11 pt makes lines of
    /// 13.43 pt, Word's 13.44, where the largest leading above the largest ascent makes
    /// 13.79; `E-symbol-font`: Liberation Sans beside the symbol font, which has Noto
    /// Sans's metrics, 14.98 pt, Word's 15.00; #657).
    ///
    /// The leading stands on the text alone, never on an inline object: Word makes a line of
    /// Times New Roman or Arial text with a picture or text box of 60 pt that object's height
    /// and the text's descent, and one of 40 pt text with an object that ends between the
    /// text's ascent and its leading as tall as the text alone (`E-line-gap-object`, #820;
    /// `E-textbox-vml-inline-shapes`, case 04). Nor does the leading stay on the baseline
    /// under text lowered further than its ascent and leading (`E-line-multiple-mixed`,
    /// cases 10 and 13).
    top: f64,
    /// `letters`, `top` and `descent` as they would be with no text raised or lowered, which
    /// give the room multiple line spacing adds.
    level_ascent: f64,
    level_top: f64,
    level_descent: f64,
    /// The tallest inline object, which stands on the baseline.
    objects: f64,
    empty: bool,
    /// How far the lowest glyph or inline object reaches below the baseline
    /// ([`Line::glyph_descent`]), minus infinity before any.
    glyphs: f64,
}

impl Default for Extent {
    fn default() -> Self {
        Self {
            ascent: 0.0,
            letters: 0.0,
            descent: 0.0,
            top: 0.0,
            level_ascent: 0.0,
            level_top: 0.0,
            level_descent: 0.0,
            objects: 0.0,
            empty: true,
            glyphs: f64::NEG_INFINITY,
        }
    }
}

impl Extent {
    /// Adds what gives the line room of `metrics` and draws no glyphs: a tab without a
    /// leader, a break, the paragraph mark, the mark of a note's reference. How far down
    /// the line draws stays as it is.
    fn add_undrawn(&mut self, metrics: LineMetrics) {
        self.add(metrics, Pt(0.0), f64::NEG_INFINITY);
    }

    /// Adds text with `metrics`, raised by `shift`, whose glyphs reach `glyphs` below the
    /// baseline.
    fn add(&mut self, metrics: LineMetrics, shift: Pt, glyphs: f64) {
        self.place(metrics, shift, glyphs);
        self.grow(metrics);
    }

    /// Counts a font of `metrics` for the room multiple line spacing adds.
    fn grow(&mut self, metrics: LineMetrics) {
        self.level_ascent = self.level_ascent.max(metrics.ascent.0);
        self.level_top = self.level_top.max(metrics.ascent.0 + metrics.leading.0);
        self.level_descent = self.level_descent.max(metrics.descent.0);
    }

    /// Makes room for text as [`add`](Self::add) does, but does not count its font for the
    /// room multiple line spacing adds, as for a list label.
    fn place(&mut self, metrics: LineMetrics, shift: Pt, glyphs: f64) {
        self.ascent = self.ascent.max(metrics.ascent.0 + shift.0);
        self.letters = self.letters.max(metrics.ascent.0 + shift.0);
        self.descent = self.descent.max(metrics.descent.0 - shift.0);
        self.top = self.top.max(metrics.ascent.0 + shift.0 + metrics.leading.0);
        self.glyphs = self.glyphs.max(glyphs);
        self.empty = false;
    }

    /// Adds an object `height` tall that stands on the baseline.
    fn raise(&mut self, height: f64) {
        self.ascent = self.ascent.max(height);
        self.objects = self.objects.max(height);
        self.glyphs = self.glyphs.max(0.0);
        self.empty = false;
    }

    /// How far above the baseline the line reaches, its leading included.
    fn top(&self) -> f64 {
        self.top.max(self.objects)
    }
}

/// The metrics of text at `size` when there is no font at all.
pub(crate) fn no_font(size: Pt) -> LineMetrics {
    LineMetrics {
        ascent: Pt(size.0 * 0.8),
        descent: Pt(size.0 * 0.2),
        leading: Pt(0.0),
    }
}

/// Where the text of a line has got to, with the tab whose alignment waits for the
/// text after it.
struct Cursor {
    x: Pt,
    /// Whether the line has anything but spaces.
    has_content: bool,
    pending: Option<Pending>,
    /// The width of the spaces after the last tab that text follows, which justification
    /// may narrow.
    inner_spaces: f64,
    /// The width of the spaces since the last text, which justification may narrow once
    /// text follows them.
    last_spaces: f64,
}

/// A centred, end or decimal tab that waits for the text after it.
#[derive(Clone, Copy, Debug)]
struct Pending {
    /// Where the tab starts.
    start: Pt,
    stop: Stop,
    /// The width of the text after the tab so far.
    text: f64,
    /// The width of that text before its decimal separator, once there is one.
    before_separator: Option<f64>,
    /// The width at the end of its first number, once that has ended.
    number_end: Option<f64>,
    /// Whether the first number has started.
    in_number: bool,
}

impl Pending {
    /// The part of the text after the tab that goes before the stop.
    fn before_stop(&self) -> f64 {
        match self.stop.kind {
            TabKind::Center => self.text / 2.0,
            TabKind::Decimal => self
                .before_separator
                .or(self.number_end)
                .or(if self.in_number {
                    Some(self.text)
                } else {
                    None
                })
                .unwrap_or(self.text),
            _ => self.text,
        }
    }

    /// The width of the tab.
    fn width(&self) -> f64 {
        (self.stop.position.0 - self.start.0 - self.before_stop()).max(0.0)
    }

    /// Adds text `width` wide, holding `what`.
    fn add(&mut self, width: f64, what: DecimalChar) {
        match what {
            DecimalChar::Separator if self.before_separator.is_none() => {
                self.before_separator = Some(self.text);
            }
            DecimalChar::Digit => self.in_number = true,
            _ => {
                if self.in_number && self.number_end.is_none() {
                    self.number_end = Some(self.text);
                }
            }
        }
        self.text += width;
    }
}

impl Cursor {
    fn new(start: Pt) -> Self {
        Self {
            x: start,
            has_content: false,
            pending: None,
            inner_spaces: 0.0,
            last_spaces: 0.0,
        }
    }

    /// The width of the spaces that text added now would have before it on the line,
    /// after the last tab.
    fn narrowable(&self) -> f64 {
        self.inner_spaces + self.last_spaces
    }

    /// Where a piece `width` wide holding `what` would end.
    fn peek(&self, width: Pt, what: DecimalChar) -> Pt {
        match self.pending {
            Some(pending) => {
                let mut pending = pending;
                pending.add(width.0, what);
                Pt(pending.start.0 + pending.width() + pending.text)
            }
            None => Pt(self.x.0 + width.0),
        }
    }

    /// Adds a piece `width` wide holding `what`.
    fn add(&mut self, width: Pt, what: DecimalChar) {
        self.x = self.peek(width, what);
        if let Some(pending) = &mut self.pending {
            pending.add(width.0, what);
        }
        self.has_content = true;
        self.inner_spaces += self.last_spaces;
        self.last_spaces = 0.0;
    }

    /// Adds a space, which may hang past the end of the line.
    fn space(&mut self, width: Pt, narrows: bool) {
        self.x = self.peek(width, DecimalChar::Other);
        if let Some(pending) = &mut self.pending {
            pending.add(width.0, DecimalChar::Other);
        }
        if narrows {
            self.last_spaces += width.0;
        }
    }

    /// Settles the pending tab: its width, and the places of the pieces from
    /// `segment` on, which until then are offsets from where the tab starts. Returns
    /// where the text after it starts, `None` without a pending tab.
    fn settle_into(&mut self, pieces: &mut [Piece], segment: usize) -> Option<f64> {
        let pending = self.pending.take()?;
        let width = pending.width();
        if let Some(tab) = segment
            .checked_sub(1)
            .and_then(|index| pieces.get_mut(index))
        {
            tab.width = Pt(width);
        }
        let origin = pending.start.0 + width;
        for piece in pieces.get_mut(segment..).unwrap_or(&mut []) {
            piece.x = Pt(origin + piece.x.0);
        }
        Some(origin)
    }

    /// Adds a tab: the stop it goes to after the current place, given the end of the
    /// line and what a tab to a stop past it does ([`PastEnd`]). Returns where the tab
    /// starts, its width so far and its leader.
    ///
    /// A tab whose stop is past the end of the line, or that has no stop, reaches the
    /// end of the line with that stop's leader, so that the text after it goes on the
    /// next line. In mode 15 the line ends before a tab to a start stop past its end
    /// after anything of the paragraph's own that shows ([`Breaker::fit`]), so such a tab
    /// reaches the end only after nothing of that kind (spaces, floating objects and a
    /// list label are not), as at the start of a line, where Word's render of
    /// `E-tab-margin-alone.docx` draws its dot leader alone on a line, from the line's
    /// start to the margin. That the tabs to centre and decimal stops past the end reach
    /// it too, in every mode, is a hypothesis until a Word render. Two stops past the end
    /// are taken all the same:
    ///
    /// - in mode 15, an end stop, at the end of the line: Word's render of
    ///   `E-tab-margin.docx` ends the text after a tab to an end stop 18 pt into the
    ///   right margin at the margin;
    /// - before mode 15, a start stop of the paragraph's own, wherever it is: Word's
    ///   renders of `E-tab-margin-alone-12.docx` and `-14.docx` put the text after it at
    ///   a stop 18 pt into the right margin, with the dot leader up to it, and at one
    ///   past the edge of the page. Hypotheses until a Word render: that the automatic
    ///   stops past the end are not taken; that mode 11 takes the paragraph's own as
    ///   modes 12 and 14 do; and that in table cells and text boxes, which the renders do
    ///   not show and where the text would run past the cell or the box, none is taken;
    ///   and that none is taken past the end of a part of a line that ends at a floating
    ///   object, nor one over `objects`, the floating objects the line meets past its end,
    ///   where the text would be drawn over the object (#663, #741).
    ///
    /// A stop at the end itself is within the line: Word's render of `cv-en-compact.docx`
    /// ends the text of an end tab at the right margin.
    fn tab(
        &mut self,
        tabs: &TabStops,
        end: Pt,
        past_end: PastEnd,
        objects: &[(Pt, Pt)],
    ) -> (Pt, Pt, TabLeader) {
        let start = self.start_tab();
        let next = tabs.next(start);
        let stop = next.and_then(|stop| {
            if stop.position.0 <= end.0 + EPSILON {
                Some(stop)
            } else if past_end == PastEnd::Wrap
                && stop.kind == TabKind::End
                && start.0 <= end.0 + EPSILON
            {
                Some(Stop {
                    position: end,
                    ..stop
                })
            } else if past_end == PastEnd::Take
                && stop.kind == TabKind::Start
                && !stop.automatic
                && !objects.iter().any(|&(from, to)| {
                    stop.position.0 > from.0 - EPSILON && stop.position.0 < to.0 - EPSILON
                })
            {
                Some(stop)
            } else {
                None
            }
        });
        let Some(stop) = stop else {
            let width = Pt((end.0 - start.0).max(0.0));
            self.x = Pt(start.0 + width.0);
            return (
                start,
                width,
                next.map_or(TabLeader::None, |stop| stop.leader),
            );
        };
        self.go_to(start, stop)
    }

    /// Adds an absolute position tab that goes to `stop`, as [`Breaker::position_stop`]
    /// gives it. Returns where the tab starts, its width so far and its leader. A tab past
    /// its place takes no room.
    fn position_tab(&mut self, stop: Stop) -> (Pt, Pt, TabLeader) {
        let start = self.start_tab();
        let position = Pt(stop.position.0.max(start.0));
        self.go_to(start, Stop { position, ..stop })
    }

    /// Settles the tab before a new one, which starts where this returns.
    fn start_tab(&mut self) -> Pt {
        if let Some(pending) = self.pending.take() {
            self.x = Pt(pending.start.0 + pending.width() + pending.text);
        }
        self.has_content = true;
        // Justification stretches only the text after the last tab.
        self.inner_spaces = 0.0;
        self.last_spaces = 0.0;
        self.x
    }

    /// Takes a tab that starts at `start` to `stop`. Returns where it starts, its width so
    /// far and its leader.
    fn go_to(&mut self, start: Pt, stop: Stop) -> (Pt, Pt, TabLeader) {
        match stop.kind {
            TabKind::Center | TabKind::End | TabKind::Decimal => {
                self.pending = Some(Pending {
                    start,
                    stop,
                    text: 0.0,
                    before_separator: None,
                    number_end: None,
                    in_number: false,
                });
                self.x = Pt(stop.position.0.max(start.0));
                (start, Pt(self.x.0 - start.0), stop.leader)
            }
            _ => {
                self.x = stop.position;
                (start, Pt(stop.position.0 - start.0), stop.leader)
            }
        }
    }
}

/// Adds unit `unit` at `x` to `pieces`, joining it to the text piece before it when it
/// continues it and `join` allows.
fn push_piece(
    pieces: &mut Vec<Piece>,
    x: Pt,
    unit: &Unit,
    hanging: bool,
    join: bool,
    scale: Scale,
) {
    if let UnitKind::Glyphs {
        item,
        run,
        glyphs,
        text,
    } = &unit.kind
    {
        if let Some(Piece {
            width,
            kind:
                PieceKind::Text {
                    item: last_item,
                    run: last_run,
                    glyphs: last_glyphs,
                    text: last_text,
                    ..
                },
            ..
        }) = pieces.last_mut()
        {
            if join
                && last_item == item
                && Arc::ptr_eq(last_run, run)
                && last_glyphs.end == glyphs.start
            {
                last_glyphs.end = glyphs.end;
                last_text.end = text.end;
                *width = Pt(width.0 + unit.width.0);
                return;
            }
        }
        pieces.push(Piece {
            x,
            width: unit.width,
            kind: PieceKind::Text {
                item: *item,
                run: Arc::clone(run),
                glyphs: glyphs.clone(),
                text: text.clone(),
                scale,
                space_extra: Pt(0.0),
                cluster_extra: Pt(0.0),
                last_extra: true,
            },
            hanging,
        });
        return;
    }
    let kind = match unit.kind {
        UnitKind::Break { item, .. } => PieceKind::Break { item },
        UnitKind::Tab { item } => PieceKind::Tab {
            item,
            leader: TabLeader::None,
        },
        UnitKind::Object { item, height } => PieceKind::Object {
            item,
            height: Some(height),
        },
        UnitKind::Zero { item } => PieceKind::Object { item, height: None },
        UnitKind::Glyphs { .. } => return,
    };
    pieces.push(Piece {
        x,
        width: unit.width,
        kind,
        hanging,
    });
}

/// Moves every piece of `line` by `by`.
fn shift(line: &mut Line, by: Pt) {
    for piece in &mut line.pieces {
        piece.x = Pt(piece.x.0 + by.0);
    }
    line.start = Pt(line.start.0 + by.0);
}

/// The break text of `itemized`: its drawn text with a character standing for each
/// piece that is not text, and where each item starts in it.
pub(crate) fn break_text(itemized: &Itemized) -> (String, Vec<usize>) {
    let mut text = String::new();
    let mut starts = Vec::with_capacity(itemized.items.len());
    for item in &itemized.items {
        starts.push(text.len());
        match item {
            Item::Text(run) => text.push_str(itemized.text.get(run.range.clone()).unwrap_or("")),
            Item::Tab(_) | Item::PositionTab(..) => text.push(PLACEHOLDER_TAB),
            Item::Break(..) => text.push(PLACEHOLDER_BREAK),
            Item::Object(_) => text.push(PLACEHOLDER_OBJECT),
            Item::NoteReference(..) | Item::Separator(..) => text.push(PLACEHOLDER_MARK),
            // An anchored object takes no room and does not change where lines end.
            Item::Anchored(_) => {}
        }
    }
    (text, starts)
}

/// The spacing after a cluster of `units` design units in a run measured by `scale`:
/// the spacing after each character (`w:spacing`), but none after a cluster that takes no
/// room, such as a soft hyphen's or a joiner's, and no more condensing than the cluster
/// is wide, so that text never moves back. Both are hypotheses until a Word render
/// (`E-spacing-condensed.docx`).
fn cluster_spacing(units: i64, scale: Scale) -> f64 {
    if units == 0 {
        return 0.0;
    }
    let advance = units as f64 * scale.per_unit;
    (advance + scale.letter_spacing.0).max(0.0) - advance
}

/// Whether bytes `text` of the drawn text are a space that may hang at the end of a
/// line.
fn is_space(itemized: &Itemized, text: &Range<usize>) -> bool {
    itemized
        .text
        .get(text.clone())
        .is_some_and(|text| !text.is_empty() && text.chars().all(|ch| ch == ' '))
}

/// How many spaces that justification widens bytes `text` of the drawn text hold.
fn stretchable_spaces(itemized: &Itemized, text: &Range<usize>) -> usize {
    itemized
        .text
        .get(text.clone())
        .map_or(0, |text| text.chars().filter(|&ch| stretches(ch)).count())
}

/// Whether justification widens `ch`: the space only. Word keeps a no-break space at its
/// width and spreads the room over the line's spaces (business/contract-ec-data-processing-
/// clauses-el, page 2, item ε: «(ΕΕ)» and «2016/679», joined by U+00A0, are 3.11 pt apart
/// in Word's PDF, while the line's other gaps are 20.2 to 20.3 pt). The documents that
/// show it are saved in compatibility mode 14; that mode 15 does the same is a hypothesis
/// until a rule document shows it (#601).
fn stretches(ch: char) -> bool {
    ch == ' '
}

/// Whether `unit` shows on its line: it takes room, or it is glyphs that are drawn all
/// the same. Those are glyphs with an advance of their own that letter spacing
/// (`w:spacing`) condenses to no width, and glyphs of a character that is not default
/// ignorable but has no advance in its font, such as a combining mark on its own or a
/// letter of a damaged font (#406). A soft hyphen, a joiner and an object of no size do
/// not show. What Word does with condensed characters is a hypothesis until a Word render
/// (`E-spacing-condensed.docx`); that it starts a character with no advance before the
/// end of the line, as it does one with an advance, is a hypothesis until a Word render
/// too.
fn shows(itemized: &Itemized, unit: &Unit) -> bool {
    unit.width.0 > 0.0
        || matches!(&unit.kind, UnitKind::Glyphs { run, glyphs, text, .. }
            if design_advance(run, glyphs) > 0
                || itemized
                    .text
                    .get(text.clone())
                    .is_some_and(|text| text.chars().any(|ch| !default_ignorable(ch))))
}

/// Whether `ch` is default ignorable, a character that is not drawn unless a font has a
/// glyph for it on purpose: the `Default_Ignorable_Code_Point` property of Unicode's
/// DerivedCoreProperties.txt (Unicode 18.0). Soft hyphens, joiners, bidirectional controls,
/// variation selectors and tags are among them.
pub(crate) fn default_ignorable(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFF8}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// The advance of glyphs `glyphs` of `run` in design units, before letter spacing.
fn design_advance(run: &ShapedRun, glyphs: &Range<usize>) -> i64 {
    run.glyphs()
        .get(glyphs.clone())
        .unwrap_or(&[])
        .iter()
        .map(|glyph| i64::from(glyph.x_advance))
        .sum()
}

/// How many clusters glyphs `glyphs` of `run` form.
fn clusters(run: &ShapedRun, glyphs: &Range<usize>) -> usize {
    let glyphs = run.glyphs().get(glyphs.clone()).unwrap_or(&[]);
    let mut count = 0;
    let mut previous = None;
    for glyph in glyphs {
        if previous != Some(glyph.cluster) {
            count += 1;
            previous = Some(glyph.cluster);
        }
    }
    count
}

/// Why a line that a break of `kind` ends, ends.
fn line_end(kind: BreakKind) -> LineEnd {
    match kind {
        BreakKind::Page => LineEnd::PageBreak,
        BreakKind::Column => LineEnd::ColumnBreak,
        _ => LineEnd::Break,
    }
}

/// The run style of item `item`.
fn item_style(itemized: &Itemized, item: usize) -> Option<RunStyleId> {
    match itemized.items.get(item)? {
        Item::Text(run) => Some(run.style),
        Item::Tab(style)
        | Item::PositionTab(_, style)
        | Item::Break(_, style)
        | Item::NoteReference(_, style)
        | Item::Separator(_, style) => Some(*style),
        Item::Object(_) | Item::Anchored(_) => None,
    }
}

/// The inline at `path` among `inlines`: an index, then indexes into the results of
/// fields.
pub(crate) fn inline_at<'a>(inlines: &'a [Inline], path: &[usize]) -> Option<&'a Inline> {
    let (first, rest) = path.split_first()?;
    let inline = inlines.get(*first)?;
    if rest.is_empty() {
        return Some(inline);
    }
    match inline {
        Inline::Field(field) => inline_at(field.result(), rest),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Alignment, ParagraphProps, RunFonts, RunStyle, Spacing};
    use crate::paragraph::{ParagraphLayout, lay_out};
    use crate::testing::{book, minimal};

    /// Lays out the inlines `make` gives for a run style in the test font at 10 pt
    /// (space 2.5 pt, `A` 6 pt; lines of 9 pt above the baseline and 2.5 below) in a
    /// column `width` wide. Returns the layout and the report's messages.
    fn lay(
        make: impl Fn(RunStyleId) -> Vec<Inline>,
        props: ParagraphProps,
        width: f64,
    ) -> (ParagraphLayout, Vec<String>) {
        lay_in(minimal(), make, props, width)
    }

    /// [`lay`] in `font`, a copy of the test font.
    fn lay_in(
        font: Vec<u8>,
        make: impl Fn(RunStyleId) -> Vec<Inline>,
        props: ParagraphProps,
        width: f64,
    ) -> (ParagraphLayout, Vec<String>) {
        lay_in_mode(font, CompatMode::Word2007, make, props, width)
    }

    /// [`lay_in`] in a document saved in compatibility mode `mode`.
    fn lay_in_mode(
        font: Vec<u8>,
        mode: CompatMode,
        make: impl Fn(RunStyleId) -> Vec<Inline>,
        props: ParagraphProps,
        width: f64,
    ) -> (ParagraphLayout, Vec<String>) {
        let book = book(vec![font]);
        let mut document =
            Document::new(crate::ir::DocumentSettings::default().with_compat_mode(mode));
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let paragraph = Paragraph::new(style)
            .with_props(props)
            .with_inlines(make(style));
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let location = Location::default();
        let layout = lay_out(
            &document,
            &paragraph,
            Pt(width),
            &mut fonts,
            &mut shaper,
            &location,
        );
        let report = fonts.into_report();
        let messages = report
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect();
        (layout, messages)
    }

    #[test]
    fn a_hyphen_shaped_nominally_on_its_own_is_reported() {
        use crate::testing::{with_hyphen, with_multiplied_a, with_soft_hyphen};
        // Review of #404: the hyphen of a soft hyphen is shaped on its own, as a piece cut
        // from its run is shaped again, so the bound on the glyphs of a character can
        // refuse it although its run was kept. In this font the hyphen-minus is the glyph
        // `A` was, which its layout tables turn into 33. `ÁÁ` and the hyphen fit in 20 pt,
        // `ÁÁÁÁ` does not.
        let font = with_multiplied_a(with_soft_hyphen(with_hyphen(minimal())), 33);
        let (layout, messages) = lay_in(
            font,
            |style| {
                vec![
                    Inline::text("ÁÁ", style),
                    Inline::soft_hyphen(style),
                    Inline::text("ÁÁ", style),
                ]
            },
            ParagraphProps::default(),
            20.0,
        );
        assert_eq!(widths(&layout), [18.0, 12.0]);
        assert_eq!(
            messages,
            [
                "the layout tables of \"Officewright Test\" cannot be used; its text is drawn \
                 without kerning, ligatures or mark positioning"
            ]
        );
    }

    #[test]
    fn a_piece_shaped_nominally_again_at_a_break_is_reported() {
        use crate::testing::{with_multiplied_a, with_table};
        // Re-check of #404: a piece of a line cut from its run is shaped again, with fewer
        // characters, so the bound on the glyphs of a character can refuse it although its
        // run was kept. `kern` version 0, one horizontal subtable of format 0 with one
        // pair: the space (1) then `A` (2), -100 units, so HarfRust marks the `A` after a
        // space unsafe to break.
        let kern: Vec<u8> = [0u16, 1, 0, 20, 1, 1, 6, 0, 0, 1, 2, 0xFF9C]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        let font = with_table(with_multiplied_a(minimal(), 33), b"kern", &kern);
        let book = book(vec![font]);
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0))
                .with_kern_min(Some(Pt(1.0))),
        );
        // The run, 12 characters in 44 glyphs, is kept. The line breaks after the space,
        // and the `A` shaped again on its own is 33 glyphs for one character: nominal.
        let paragraph = Paragraph::new(style).with_inlines([Inline::text("ÁÁÁÁÁÁÁÁÁÁ A", style)]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let location = Location::default();
        let layout = lay_out(
            &document,
            &paragraph,
            Pt(100.0),
            &mut fonts,
            &mut shaper,
            &location,
        );
        let messages: Vec<String> = fonts
            .into_report()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect();
        assert_eq!(widths(&layout), [60.0, 6.0]);
        assert_eq!(
            messages,
            [
                "the layout tables of \"Officewright Test\" cannot be used; its text is drawn \
                 without kerning, ligatures or mark positioning"
            ]
        );
    }

    #[test]
    fn a_hyphen_measured_but_not_drawn_is_not_reported() {
        use crate::testing::{with_hyphen, with_multiplied_a, with_soft_hyphen};
        // Issue #408: the hyphen of `a_hyphen_shaped_nominally_on_its_own_is_reported`,
        // which its face's layout tables cannot shape, is measured at the soft hyphen
        // between `ÁÁ` and `ÁÁ`, here on one line of 100 pt and in the widths of a table
        // cell's content, but drawn nowhere: nothing is reported.
        let font = with_multiplied_a(with_soft_hyphen(with_hyphen(minimal())), 33);
        let make = |style| {
            vec![
                Inline::text("ÁÁ", style),
                Inline::soft_hyphen(style),
                Inline::text("ÁÁ", style),
            ]
        };
        let (layout, messages) = lay_in(font.clone(), make, ParagraphProps::default(), 100.0);
        assert_eq!(widths(&layout), [24.0]);
        assert!(messages.is_empty(), "{messages:?}");
        let book = book(vec![font]);
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let paragraph = Paragraph::new(style).with_inlines(make(style));
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let (min, max) = crate::paragraph::content_widths(
            &document,
            (&paragraph, None),
            (&mut fonts, &mut shaper),
            &Location::default(),
            None,
        );
        // The narrowest is `ÁÁ` and its hyphen, which was measured.
        assert_eq!((min, max), (Pt(18.0), Pt(24.0)));
        assert!(fonts.into_report().is_empty());
    }

    #[test]
    fn a_piece_shaped_again_and_undone_is_not_reported() {
        use crate::testing::{with_multiplied_a, with_table};
        // Issue #408: the `A` of `a_piece_shaped_nominally_again_at_a_break_is_reported`
        // shaped again at a cut after the space, which its face's layout tables cannot
        // shape on its own, and the cut undone, as `Breaker::refit` undoes one a line gives
        // up: the line drawn holds the run as first shaped, and nothing is reported. As
        // first shaped, the `A` is 33 glyphs of 6 pt kerned 1 pt closer to the space: the
        // run is 259.5 pt wide, and fits in 300.
        let kern: Vec<u8> = [0u16, 1, 0, 20, 1, 1, 6, 0, 0, 1, 2, 0xFF9C]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        let font = with_table(with_multiplied_a(minimal(), 33), b"kern", &kern);
        let book = book(vec![font]);
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0))
                .with_kern_min(Some(Pt(1.0))),
        );
        let paragraph = Paragraph::new(style).with_inlines([Inline::text("ÁÁÁÁÁÁÁÁÁÁ A", style)]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let location = Location::default();
        let itemized =
            crate::itemize::itemize(&document, paragraph.inlines(), &mut fonts, &location);
        let shaped =
            crate::itemize::shape_runs(&document, &itemized, &mut fonts, &mut shaper, &location);
        let input = Input {
            document: &document,
            paragraph: &paragraph,
            width: Pt(300.0),
            location: &location,
            cell: false,
            around: None,
            boxes: &[],
            in_box: false,
        };
        let mut breaker = Breaker::new(input, &itemized, &shaped, &mut fonts, &mut shaper);
        // Ten units of `Á`, the space and the `A`: the cut before the `A` shapes it again.
        assert_eq!(breaker.units.len(), 12);
        assert_eq!(breaker.settle(0, 11, LineEnd::Wrap), 11);
        let splice = breaker.splice.take().expect("the cut shaped again");
        breaker.undo(splice, 11);
        let lines = breaker.lines();
        assert_eq!(
            lines.iter().map(|line| line.width.0).collect::<Vec<_>>(),
            [259.5]
        );
        assert!(fonts.into_report().is_empty());
    }

    fn text(text: &'static str) -> impl Fn(RunStyleId) -> Vec<Inline> {
        move |style| vec![Inline::text(text, style)]
    }

    fn widths(layout: &ParagraphLayout) -> Vec<f64> {
        layout.lines.iter().map(|line| line.width.0).collect()
    }

    #[test]
    fn east_asian_text_no_font_has_keeps_the_room_of_an_east_asian_font() {
        // #893: 10 pt text; each 中 is a cell 1 em wide in a line of 1.297 em, though the
        // missing-glyph shape of the test font is half an em wide and its line 11.5 pt high.
        let (layout, _) = lay(text("中中中"), ParagraphProps::default(), 25.0);
        assert_eq!(widths(&layout), [20.0, 10.0]);
        for line in &layout.lines {
            assert!((line.height.0 - 12.96875).abs() < 1e-9, "{line:?}");
            assert!((line.baseline.0 - 10.078125).abs() < 1e-9, "{line:?}");
        }
        // A line that holds text of the test font too reaches as far as the cell does.
        let (layout, _) = lay(text("A中"), ParagraphProps::default(), 50.0);
        assert!((layout.lines[0].height.0 - 12.96875).abs() < 1e-9);
        // A letter the font lacks has no such cell.
        let (layout, _) = lay(text("BB"), ParagraphProps::default(), 50.0);
        assert_eq!(widths(&layout), [10.0]);
        assert!((layout.lines[0].height.0 - 11.5).abs() < 1e-9);
    }

    #[test]
    fn lines_of_a_missing_east_asian_font_are_as_high_as_its_own_whatever_they_hold() {
        // The room is the font's: Word raises lines of Latin letters in MS Gothic (Word sweep,
        // family 2). That an empty paragraph in it is as high is a hypothesis.
        let book = book(vec![crate::testing::with_family(
            minimal(),
            "Liberation Serif",
        )]);
        for (text, east_asian, height) in [
            ("A", true, 12.96875),
            ("B", true, 12.96875),
            ("", true, 12.96875),
            ("A", false, 11.5),
            ("", false, 11.5),
        ] {
            let mut document = Document::default();
            document
                .add_font(crate::ir::FontDescription::new("MS Gothic").with_east_asian(east_asian));
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("MS Gothic"))
                    .with_size(Pt(10.0)),
            );
            let inlines = (!text.is_empty()).then(|| Inline::text(text, style));
            let paragraph = Paragraph::new(style).with_inlines(inlines);
            let layout = lay_out(
                &document,
                &paragraph,
                Pt(200.0),
                &mut Fonts::for_document(&book, &document),
                &mut Shaper::new(),
                &Location::default(),
            );
            let line = layout.lines.first().expect("a line");
            assert!((line.height.0 - height).abs() < 1e-9, "{text:?}: {line:?}");
            // The depth that tells whether the line fits on its page is the same font's.
            assert_eq!(line.glyph_descent, line.descent, "{text:?}");
        }
    }

    #[test]
    fn a_superscript_or_subscript_in_a_missing_east_asian_font_leaves_its_line_as_high() {
        // The line is the missing font's at the size of the text beside it, and the glyphs
        // reach down as that font's do at the size they are drawn at, 60 % by the font that
        // draws them, moved by its rise of 3.5 pt and its drop of 1 pt; the dots of a leader
        // likewise.
        use crate::ir::VerticalPosition::{Subscript, Superscript};
        let book = book(vec![crate::testing::with_family(
            minimal(),
            "Liberation Serif",
        )]);
        let mut document = Document::default();
        document.add_font(crate::ir::FontDescription::new("MS Gothic").with_east_asian(true));
        let plain = RunStyle::default()
            .with_fonts(RunFonts::new("MS Gothic"))
            .with_size(Pt(10.0));
        let mark = document.add_run_style(plain.clone());
        for (vertical, shift) in [(Superscript, 3.5), (Subscript, -1.0)] {
            let style = document.add_run_style(plain.clone().with_vertical(vertical));
            for inline in [
                Inline::text("A", style),
                Inline::text("中", style),
                Inline::tab(style),
            ] {
                let name = format!("{vertical:?} {inline:?}");
                let props = ParagraphProps::default().with_tabs([crate::ir::TabStop::default()
                    .with_position(Pt(40.0))
                    .with_kind(TabKind::Start)
                    .with_leader(TabLeader::Dot)]);
                let paragraph = Paragraph::new(mark)
                    .with_props(props)
                    .with_inlines([inline]);
                let layout = lay_out(
                    &document,
                    &paragraph,
                    Pt(200.0),
                    &mut Fonts::for_document(&book, &document),
                    &mut Shaper::new(),
                    &Location::default(),
                );
                let line = layout.lines.first().expect("a line");
                assert!((line.height.0 - 12.96875).abs() < 1e-9, "{name}: {line:?}");
                let depth = 6.0 * 74.0 / 256.0 - shift;
                assert!(
                    (line.glyph_descent.0 - depth).abs() < 1e-9,
                    "{name}: {line:?}"
                );
            }
        }
    }

    #[test]
    fn justification_widens_the_spaces_but_not_a_no_break_space() {
        // "A A A A" joined by a no-break space after the first A: 31.5 pt of 35 pt on the
        // first line. The 3.5 pt go to its two spaces, 1.75 pt each; the no-break space
        // keeps its 2.5 pt.
        let both = ParagraphProps::default().with_alignment(Alignment::Both);
        let (layout, _) = lay(text("A\u{A0}A A A A"), both, 35.0);
        assert_eq!(widths(&layout), [35.0, 6.0]);
        let line = layout.lines.first().expect("a line");
        let glyphs: Vec<(f64, f64)> = line
            .pieces
            .iter()
            .flat_map(|piece| piece.glyphs(&layout.itemized))
            .map(|glyph| (glyph.x.0, glyph.advance.0))
            .collect();
        assert_eq!(
            glyphs,
            [
                (0.0, 6.0),
                (6.0, 2.5),
                (8.5, 6.0),
                (14.5, 4.25),
                (18.75, 6.0),
                (24.75, 4.25),
                (29.0, 6.0),
                (35.0, 2.5)
            ]
        );
    }

    #[test]
    fn a_justified_line_narrows_its_spaces_by_a_quarter_to_hold_the_next_word() {
        // "AA AA AA" is 41 pt with spaces of 2.5 pt; in 40 pt its two spaces narrow to
        // 2 pt, from Word 2013's mode on.
        let both = || ParagraphProps::default().with_alignment(Alignment::Both);
        let lay = |mode, width| lay_in_mode(minimal(), mode, text("AA AA AA"), both(), width).0;
        let layout = lay(CompatMode::Word2013, 40.0);
        assert_eq!(widths(&layout), [40.0]);
        let line = layout.lines.first().expect("a line");
        let glyphs: Vec<(f64, f64)> = line
            .pieces
            .iter()
            .flat_map(|piece| piece.glyphs(&layout.itemized))
            .map(|glyph| (glyph.x.0, glyph.advance.0))
            .collect();
        assert_eq!(
            glyphs,
            [
                (0.0, 6.0),
                (6.0, 6.0),
                (12.0, 2.0),
                (14.0, 6.0),
                (20.0, 6.0),
                (26.0, 2.0),
                (28.0, 6.0),
                (34.0, 6.0)
            ]
        );
        // So does a line that wraps, which keeps its last word whole.
        let (layout, _) = lay_in_mode(
            minimal(),
            CompatMode::Word2013,
            text("AA AA AA AA"),
            both(),
            40.0,
        );
        assert_eq!(widths(&layout), [40.0, 12.0]);
        // They narrow by a quarter at most, to 1.875 pt in 39.75 pt. A little narrower,
        // the last word goes to the next line whole, as it does in Word 2010's mode and in
        // a paragraph aligned at its start.
        assert_eq!(widths(&lay(CompatMode::Word2013, 39.75)), [39.75]);
        assert_eq!(widths(&lay(CompatMode::Word2013, 39.7)), [39.7, 12.0]);
        assert_eq!(widths(&lay(CompatMode::Word2010, 40.0)), [40.0, 12.0]);
        let start = ParagraphProps::default();
        let (layout, _) = lay_in_mode(
            minimal(),
            CompatMode::Word2013,
            text("AA AA AA"),
            start,
            40.0,
        );
        assert_eq!(widths(&layout), [26.5, 12.0]);
        // Only the spaces after the line's last tab narrow: "AA AA AA" after the tab ends
        // 1 pt past 76 pt, which its two spaces make up, and 2 pt past 75 pt, which the
        // three spaces before the tab would have helped to.
        let tabbed = |style| {
            vec![
                Inline::text("A A A A", style),
                Inline::tab(style),
                Inline::text("AA AA AA", style),
            ]
        };
        let lines = |width| {
            let both = ParagraphProps::default().with_alignment(Alignment::Both);
            let (layout, _) = lay_in_mode(minimal(), CompatMode::Word2013, tabbed, both, width);
            layout.lines.len()
        };
        assert_eq!(lines(76.0), 1);
        assert_eq!(lines(75.0), 2);
    }

    #[test]
    fn what_a_justified_line_may_narrow() {
        let both = || ParagraphProps::default().with_alignment(Alignment::Both);
        let word = |words: &'static str, width| {
            lay_in_mode(minimal(), CompatMode::Word2013, text(words), both(), width).0
        };
        // The space before a word of one letter counts: "AA AA A" is 35 pt, and in 34 pt
        // its two spaces make up the 1 pt.
        assert_eq!(widths(&word("AA AA A", 34.0)), [34.0]);
        // No more than a quarter: 41 pt in 39.7 pt needs 1.3 pt of 5 pt of spaces.
        assert_eq!(widths(&word("AA AA AA", 39.7)), [39.7, 12.0]);
        // And the word may reach past the end by no more than 35 % of its width with the
        // space before it: "AA AA AA AA AA A" is 78.5 pt, and the last "A" with its space
        // is 8.5 pt, which may reach 2.975 pt past the end. In 75.55 pt it is 2.95 pt past
        // and stays; in 75.5 pt it is 3 pt past and goes to the next line, though its
        // five spaces would make up 3.125 pt.
        assert_eq!(widths(&word("AA AA AA AA AA A", 75.55)), [75.55]);
        assert_eq!(widths(&word("AA AA AA AA AA A", 75.5)), [75.5, 6.0]);
        // A run of letters cut between two of them, with no place to end before: the
        // cut may come after a letter that the space before it makes room for. "AA " and
        // four letters end 0.2 pt past 38.3 pt, which the space's half point covers.
        let cut = word("AA \u{2060}AAAAAAAAAA", 38.3);
        assert_eq!(widths(&cut).first().copied(), Some(38.3));
        assert_eq!(cut.lines.len(), 2);
        // A line too wide for want of a place to end keeps its spaces: no line may start
        // with "!" (UAX #14 LB13), so the three spaces before it cannot end a line, and
        // "   !", the font's missing glyph 5 pt wide, is 12.5 pt in 10 pt, more than a
        // quarter of the spaces, 1.875 pt, makes up.
        let held = word("   !AAAA", 10.0);
        let line = held.lines.first().expect("a line");
        assert!(line.overflow);
        assert_eq!(widths(&held).first().copied(), Some(12.5));
        let advances: Vec<f64> = line
            .pieces
            .iter()
            .flat_map(|piece| piece.glyphs(&held.itemized))
            .map(|glyph| glyph.advance.0)
            .collect();
        assert_eq!(advances, [2.5, 2.5, 2.5, 5.0]);
        // In 10.7 pt it is 1.8 pt past the end: the spaces make that up, and count in the
        // word, which without them would hold at 1.75 pt.
        let held = word("   !AAAA", 10.7);
        assert!(!held.lines.first().expect("a line").overflow);
        assert_eq!(widths(&held).first().copied(), Some(10.7));
    }

    /// The first line's characters of `content`, justified in mode 15 in `width`.
    fn first_line_justified(content: impl Fn(RunStyleId) -> Vec<Inline>, width: f64) -> String {
        let both = ParagraphProps::default().with_alignment(Alignment::Both);
        let (layout, _) = lay_in_mode(minimal(), CompatMode::Word2013, content, both, width);
        line_texts(&layout).into_iter().next().expect("a line")
    }

    #[test]
    fn a_held_word_stays_whole_before_what_does_not_show() {
        use crate::ir::{InlineObject, ObjectContent, Size, TextBox};
        // "AA" six times is 84.5 pt, and in 82 pt its five spaces make up the 2.5 pt. What
        // follows the last of them without showing, before the next place the line may
        // end, takes nothing from that: the line keeps the whole word.
        let words = "AA AA AA AA AA AA";
        for after in [
            " AA",
            " \u{200E} AA",
            " \u{200F} AA",
            " \u{200C} AA",
            "\u{200E} AA",
            " \u{200E} \u{200E} AA",
        ] {
            let content = |style| vec![Inline::text(format!("{words}{after}"), style)];
            let line = first_line_justified(content, 82.0);
            assert_eq!(line.matches('A').count(), 12, "{after:?}: {line:?}");
        }
        // A soft hyphen between spaces, and an inline object of no size, with spaces around
        // it and without.
        let object = || {
            Inline::Object(InlineObject::new(
                ObjectContent::text_box(TextBox::default()),
                Size::new(Pt(0.0), Pt(0.0)),
            ))
        };
        for (before, hyphen, after) in [
            (" ", true, " AA"),
            ("", true, " AA"),
            (" ", false, " AA"),
            ("", false, " AA"),
            ("", false, "AA"),
        ] {
            let content = |style| {
                let between = if hyphen {
                    Inline::soft_hyphen(style)
                } else {
                    object()
                };
                vec![
                    Inline::text(format!("{words}{before}"), style),
                    between,
                    Inline::text(after, style),
                ]
            };
            let line = first_line_justified(content, 82.0);
            let letters = line.matches('A').count();
            assert_eq!(letters, 12, "{before:?} {hyphen} {after:?}: {line:?}");
        }
    }

    #[test]
    fn a_word_after_a_tab_is_held_by_its_own_width() {
        use crate::ir::TabStop;
        // "AA" six times after a tab: the last of them may reach 3.125 pt past the end, a
        // quarter of the five spaces after the tab, which is less than 35 % of the word
        // with its space, 5.075 pt. So it is after a tab that ends the text at its stop, or
        // centres it, though the word then moves the line's end by less than its width.
        // That Word holds a word after a tab as any other is a hypothesis.
        let content = |style| {
            vec![
                Inline::text("AA", style),
                Inline::tab(style),
                Inline::text("AA AA AA AA AA AA", style),
            ]
        };
        // The tab, its stop, and where the text, 84.5 pt, ends: from the stop on; from the
        // "AA" before the tab on, as it does not fit between that and the stop; and around
        // the stop.
        for (kind, stop, end) in [
            (TabKind::Start, 20.0, 104.5),
            (TabKind::End, 93.2, 96.5),
            (TabKind::Center, 55.0, 97.25),
        ] {
            let held = |width: f64| {
                let props = ParagraphProps::default()
                    .with_alignment(Alignment::Both)
                    .with_tabs([TabStop::default().with_position(Pt(stop)).with_kind(kind)]);
                let (layout, _) =
                    lay_in_mode(minimal(), CompatMode::Word2013, content, props, width);
                let line = line_texts(&layout).into_iter().next().expect("a line");
                line.matches('A').count()
            };
            assert_eq!(held(end - 3.1), 14, "{kind:?}");
            assert_eq!(held(end - 3.2), 12, "{kind:?}");
        }
    }

    #[test]
    fn the_hyphen_of_a_soft_hyphen_counts_in_the_word_a_line_holds() {
        // "AA" eight times, "A" and a hyphen: the word "A-" with the space before it may
        // reach further past the end than "A" alone, which 35 % would hold at 2.975 pt.
        let content = |style| {
            vec![
                Inline::text("AA AA AA AA AA AA AA AA A", style),
                Inline::soft_hyphen(style),
                Inline::text("AAAA", style),
            ]
        };
        let alone = |style| {
            vec![
                Inline::text("A", style),
                Inline::soft_hyphen(style),
                Inline::text("AAAA", style),
            ]
        };
        let hyphen = widths(&lay(alone, ParagraphProps::default(), 20.0).0)[0] - 6.0;
        let end = 122.0 + hyphen;
        let share = 0.35 * (8.5 + hyphen);
        assert!(share > 3.5 && share < 5.0, "{hyphen}");
        assert_eq!(
            first_line_justified(content, end - 3.5)
                .matches('A')
                .count(),
            17
        );
        assert_eq!(
            first_line_justified(content, end - share - 0.1)
                .matches('A')
                .count(),
            16
        );
    }

    #[test]
    fn the_hyphen_of_a_soft_hyphen_may_need_the_spaces_narrowed() {
        // The width of the hyphen drawn at a soft hyphen, from a line that ends there.
        let alone = |style| {
            vec![
                Inline::text("AAAA", style),
                Inline::soft_hyphen(style),
                Inline::text("AAAA", style),
            ]
        };
        let (layout, _) = lay(alone, ParagraphProps::default(), 40.0);
        let hyphen = widths(&layout)[0] - 24.0;
        assert!(hyphen > 0.0, "{:?}", widths(&layout));
        // "AA AA AA" and the hyphen end 0.5 pt past the line: the spaces make room for
        // the hyphen, and the line ends at the soft hyphen, not before the last "AA".
        let both = ParagraphProps::default().with_alignment(Alignment::Both);
        let hyphenated = |style| {
            vec![
                Inline::text("AA AA AA", style),
                Inline::soft_hyphen(style),
                Inline::text("AAAA", style),
            ]
        };
        let width = 41.0 + hyphen - 0.5;
        let (layout, _) = lay_in_mode(minimal(), CompatMode::Word2013, hyphenated, both, width);
        assert_eq!(widths(&layout), [width, 24.0]);
    }

    #[test]
    fn each_run_s_leading_stands_on_its_own_ascent() {
        use crate::metrics::{TypoRule, line_metrics};
        use crate::testing::{face, renamed, with_typo_metrics};
        // #657: a line's top is the highest of each run's ascent with its own leading on
        // top, as Word's lines of mixed fonts in `E-symbol-font` show. Two copies of the
        // test font at 10 pt, one with its Windows metrics and no leading, the other with
        // its typographic metrics, a shorter ascent and a leading: the line takes the
        // taller ascent, and the other run's leading adds nothing above it.
        let windows = minimal();
        let typo = renamed(with_typo_metrics(minimal()), "Officewright Typo");
        let size = Pt(10.0);
        let a = line_metrics(&face(windows.clone()), size, TypoRule::default());
        let b = line_metrics(&face(typo.clone()), size, TypoRule::default());
        // The case the rule is about: the taller run has the smaller leading.
        assert!(
            a.ascent.0 > b.ascent.0 + b.leading.0 && a.leading.0 < b.leading.0,
            "{a:?} {b:?}"
        );
        let book = book(vec![windows, typo]);
        let mut document = Document::default();
        let style = |family: &str, document: &mut Document| {
            document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new(family))
                    .with_size(size),
            )
        };
        let tall = style("Officewright Test", &mut document);
        let gapped = style("Officewright Typo", &mut document);
        let paragraph = Paragraph::new(tall)
            .with_inlines([Inline::text("A ", tall), Inline::text("A", gapped)]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let location = Location::default();
        let layout = lay_out(
            &document,
            &paragraph,
            Pt(100.0),
            &mut fonts,
            &mut shaper,
            &location,
        );
        let line = layout.lines.first().expect("a line");
        let top = (a.ascent.0 + a.leading.0).max(b.ascent.0 + b.leading.0);
        let bottom = a.descent.0.max(b.descent.0);
        assert!((line.height.0 - (top + bottom)).abs() < 1e-9, "{line:?}");
        assert!((line.baseline.0 - top).abs() < 1e-9, "{line:?}");
    }

    #[test]
    fn lines_in_a_stand_in_for_georgia_are_as_high_as_word_s_in_georgia() {
        use crate::testing::with_family;
        // Word sets lines in Georgia 1.1361 em apart (`E-line-fonts.docx`): so do lines in
        // the font that stands in for it, with text and without, while text in that font
        // under its own name keeps the font's 1.15 em.
        let book = book(vec![with_family(minimal(), "Liberation Serif")]);
        for (family, text, leader, height, baseline) in [
            ("Georgia", "A", TabLeader::None, 13.6332, 11.016),
            ("Georgia", "", TabLeader::None, 13.6332, 11.016),
            ("Georgia", "", TabLeader::Dot, 13.6332, 11.016),
            ("Liberation Serif", "A", TabLeader::None, 13.8, 10.8),
            ("Liberation Serif", "", TabLeader::Dot, 13.8, 10.8),
        ] {
            let mut document = Document::default();
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new(family))
                    .with_size(Pt(12.0)),
            );
            let typed = (!text.is_empty()).then(|| Inline::text(text, style));
            let tab = (leader != TabLeader::None).then(|| Inline::tab(style));
            let stop = crate::ir::TabStop::default().with_position(Pt(100.0));
            let paragraph = Paragraph::new(style)
                .with_props(ParagraphProps::default().with_tabs([stop.with_leader(leader)]))
                .with_inlines(typed.into_iter().chain(tab));
            let layout = lay_out(
                &document,
                &paragraph,
                Pt(200.0),
                &mut Fonts::new(&book),
                &mut Shaper::new(),
                &Location::default(),
            );
            let line = layout.lines.first().expect("a line");
            assert!((line.height.0 - height).abs() < 1e-9, "{family}: {line:?}");
            // Word's baseline in Georgia is 0.918 em below the top of the line, as the
            // shading of `E-line-fonts.docx` shows it; the face's own is at its 0.9 em.
            assert!(
                (line.baseline.0 - baseline).abs() < 1e-9,
                "{family}: {line:?}"
            );
            // The glyphs reach as far down as the line does: whether a line still fits on its
            // page goes by Georgia's descent too, for text and for the dots of a leader.
            assert!(
                (line.glyph_descent.0 - (height - baseline)).abs() < 1e-9,
                "{family}: {line:?}"
            );
        }
    }

    #[test]
    fn a_line_is_measured_by_the_font_word_has_its_text_in() {
        // 10 pt text by both rules for missing fonts: the lines of Georgia, 11.361 pt, and
        // those of an East Asian font, 12.96875 pt, where the test font's own are 11.5 pt.
        use crate::ir::FontDescription;
        use crate::testing::{with_code_pages, with_family, with_ideograph};
        let serif = || with_family(minimal(), "Liberation Serif");
        let gelasio = || with_ideograph(with_family(minimal(), "Gelasio"));
        let east_asian = |font: &str, other: Option<&str>| {
            FontDescription::new(font)
                .with_east_asian(true)
                .with_alternative_name(other.map(Into::into))
        };
        let (georgia, cell) = (11.361, 12.96875);
        let cases = [
            // The font table calls Georgia an East Asian font: its lines are measured.
            (
                vec![serif()],
                Some(east_asian("Georgia", None)),
                RunFonts::new("Georgia"),
                "A",
                georgia,
            ),
            // The font that stands in for it is one: its raised lines are not Georgia's.
            (
                vec![with_code_pages(serif(), 1 << 17)],
                None,
                RunFonts::new("Georgia"),
                "A",
                georgia,
            ),
            // A missing East Asian font whose other name is Georgia, whichever font there is
            // for that.
            (
                vec![serif()],
                Some(east_asian("Absent Song", Some("Georgia"))),
                RunFonts::new("Absent Song"),
                "A",
                georgia,
            ),
            (
                vec![gelasio()],
                Some(east_asian("Absent Song", Some("Georgia"))),
                RunFonts::new("Absent Song"),
                "A",
                georgia,
            ),
            // Text in a missing East Asian font that Georgia's stand-in draws, as another font
            // of the run: Word has it in the East Asian font.
            (
                vec![serif(), gelasio()],
                Some(east_asian("MS Gothic", None)),
                RunFonts::new("MS Gothic").with_complex_script("Georgia"),
                "中",
                cell,
            ),
            // Chinese text in Georgia, which no font has: Word has it in an East Asian font.
            (vec![serif()], None, RunFonts::new("Georgia"), "中", cell),
            // Liberation Serif as LibreOffice 3 describes it (`tdf103931.docx`), where its twin
            // is there: the font that draws the text is the one Word has it in.
            (
                vec![with_family(minimal(), "Times New Roman")],
                Some(east_asian("Liberation Serif", Some("Times New Roman"))),
                RunFonts::new("Liberation Serif"),
                "A",
                11.5,
            ),
        ];
        for (case, (faces, description, fonts, typed, height)) in cases.into_iter().enumerate() {
            let book = book(faces);
            let mut document = Document::default();
            if let Some(description) = description {
                document.add_font(description);
            }
            let style =
                document.add_run_style(RunStyle::default().with_fonts(fonts).with_size(Pt(10.0)));
            let paragraph = Paragraph::new(style).with_inlines([Inline::text(typed, style)]);
            let layout = lay_out(
                &document,
                &paragraph,
                Pt(200.0),
                &mut Fonts::for_document(&book, &document),
                &mut Shaper::new(),
                &Location::default(),
            );
            let line = layout.lines.first().expect("a line");
            assert!((line.height.0 - height).abs() < 1e-9, "{case}: {line:?}");
            assert_eq!(line.glyph_descent, line.descent, "{case}");
        }
    }

    #[test]
    fn a_font_that_is_there_has_its_own_line_whatever_name_it_is_found_by() {
        // Review of #955: the font table calls Zen Kaku and Zen Kaku Medium East Asian. A font
        // that has the one as its typographic family name, or is a variable font with the
        // other as a named instance, is there: 10 pt text has its raised line, 14.96 pt for
        // the 11.5 pt of the test font with a Japanese code page, as when the document names
        // it as Word does, not the 12.96875 pt of a font that is missing.
        use crate::ir::FontDescription;
        use crate::testing::{with_code_pages, with_instance, with_typographic_family};
        let japanese = || with_code_pages(minimal(), 1 << 17);
        let typographic = with_typographic_family(japanese(), "Zen Kaku W4", "Zen Kaku");
        let variable = with_instance(japanese(), "Zen Kaku", "Medium");
        for (font, name) in [
            (typographic.clone(), "Zen Kaku W4"),
            (typographic, "Zen Kaku"),
            (variable.clone(), "Zen Kaku"),
            (variable, "Zen Kaku Medium"),
        ] {
            let book = book(vec![font]);
            let mut document = Document::default();
            document.add_font(FontDescription::new(name).with_east_asian(true));
            let style = RunStyle::default().with_fonts(RunFonts::new(name));
            let style = document.add_run_style(style.with_size(Pt(10.0)));
            let paragraph = Paragraph::new(style).with_inlines([Inline::text("A", style)]);
            let layout = lay_out(
                &document,
                &paragraph,
                Pt(200.0),
                &mut Fonts::for_document(&book, &document),
                &mut Shaper::new(),
                &Location::default(),
            );
            let line = layout.lines.first().expect("a line");
            assert!((line.height.0 - 14.96).abs() < 1e-9, "{name}: {line:?}");
        }
    }

    #[test]
    fn a_tab_gives_its_line_no_height_in_any_font() {
        use crate::metrics::{TypoRule, line_metrics};
        use crate::testing::{face, renamed, with_symbol_cmap};
        // #687: Word keeps a line of Calibri text with a tab in Officewright Test Symbol as
        // tall as one without it (`E-tab-leader-no-underscore.docx`, cases 01 to 05). A tab
        // at 20 pt in Symb, a symbol font, before "A" at 10 pt in the test font: the line is
        // as tall as the text. A tab at 20 pt in the test font alike (#801).
        let symbol = renamed(with_symbol_cmap(minimal()), "Officewright Symb");
        let book = book(vec![minimal(), symbol]);
        let height = |tab_family: &str| -> f64 {
            let mut document = Document::default();
            let text = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let tab = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new(tab_family))
                    .with_size(Pt(20.0)),
            );
            let paragraph =
                Paragraph::new(text).with_inlines([Inline::tab(tab), Inline::text("A", text)]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let location = Location::default();
            let layout = lay_out(
                &document,
                &paragraph,
                Pt(200.0),
                &mut fonts,
                &mut shaper,
                &location,
            );
            layout.lines.first().map_or(f64::NAN, |line| line.height.0)
        };
        let text = line_metrics(&face(minimal()), Pt(10.0), TypoRule::default());
        let alone = text.ascent.0 + text.leading.0 + text.descent.0;
        assert!((height("Officewright Symb") - alone).abs() < 1e-9);
        assert!((height("Officewright Test") - alone).abs() < 1e-9);
        // Review of #760: Wingdings, a symbol font that is not installed here, alike.
        assert!((height("Wingdings") - alone).abs() < 1e-9);
    }

    #[test]
    fn a_line_of_tabs_alone_is_as_tall_as_an_empty_one() {
        use crate::ir::VerticalPosition;
        use crate::metrics::{TypoRule, line_metrics};
        use crate::testing::face;
        // Word's render of `E-tab-line-height.docx`, cases 13 to 15 (#801): a line that holds
        // only a tab is as tall as an empty line of the paragraph's mark. Here the mark has
        // 10 pt and the tab 20; with a dot leader the line draws as far down as its dots.
        let book = book(vec![minimal()]);
        let line = |leader: TabLeader, vertical: VerticalPosition, typed: bool| {
            let mut document = Document::default();
            let mut style = |size, vertical| {
                document.add_run_style(
                    RunStyle::default()
                        .with_fonts(RunFonts::new("Officewright Test"))
                        .with_size(Pt(size))
                        .with_vertical(vertical),
                )
            };
            let mark = style(10.0, VerticalPosition::Baseline);
            let tab = style(20.0, vertical);
            let stop = crate::ir::TabStop::default().with_position(Pt(100.0));
            let props = ParagraphProps::default().with_tabs([stop.with_leader(leader)]);
            let paragraph = Paragraph::new(mark)
                .with_props(props)
                .with_inlines([if typed {
                    Inline::text("A", tab)
                } else {
                    Inline::tab(tab)
                }]);
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            let location = Location::default();
            let layout = lay_out(
                &document,
                &paragraph,
                Pt(200.0),
                &mut fonts,
                &mut shaper,
                &location,
            );
            let line = layout.lines.first().expect("a line");
            (line.height.0, line.glyph_descent.0)
        };
        let of = |size| line_metrics(&face(minimal()), Pt(size), TypoRule::default());
        let (mark, tab) = (of(10.0), of(20.0));
        let empty = mark.ascent.0 + mark.leading.0 + mark.descent.0;
        let (height, glyphs) = line(TabLeader::None, VerticalPosition::Baseline, false);
        assert!((height - empty).abs() < 1e-9, "{height}");
        assert!((glyphs - mark.descent.0).abs() < 1e-9, "{glyphs}");
        let (height, glyphs) = line(TabLeader::Dot, VerticalPosition::Baseline, false);
        assert!((height - empty).abs() < 1e-9, "{height}");
        assert!((glyphs - tab.descent.0).abs() < 1e-9, "{glyphs}");
        // The dots of a subscript's leader are drawn as small as its text is, and reach as
        // far down.
        let (_, dots) = line(TabLeader::Dot, VerticalPosition::Subscript, false);
        let (_, typed) = line(TabLeader::None, VerticalPosition::Subscript, true);
        assert!((dots - typed).abs() < 1e-9, "{dots} {typed}");
    }

    #[test]
    fn an_inline_object_sets_the_top_of_a_line_without_leading() {
        use crate::ir::{
            CompatFlag, DocumentSettings, ImageData, ImageFormat, InlineObject, ObjectContent,
            Picture, Size,
        };
        // Review of #670: with `noLeading` the line's top is its largest ascent, and an inline
        // picture 30 pt high beside 10 pt text of the test font sets it: the baseline 30 pt
        // below the top, and the line as tall as the picture and the text's descent.
        let book = book(vec![minimal()]);
        let mut document =
            Document::new(DocumentSettings::default().with_compat_flags([CompatFlag::NoLeading]));
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let paragraph = Paragraph::new(style).with_inlines([
            Inline::text("A", style),
            Inline::Object(InlineObject::new(
                ObjectContent::Picture(Picture::new(image)),
                Size::new(Pt(40.0), Pt(30.0)),
            )),
        ]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let location = Location::default();
        let layout = lay_out(
            &document,
            &paragraph,
            Pt(200.0),
            &mut fonts,
            &mut shaper,
            &location,
        );
        let line = layout.lines.first().expect("a line");
        assert_eq!(line.baseline, Pt(30.0));
        assert!(line.height.0 > 30.0 && line.height.0 < 35.0, "{line:?}");
    }

    #[test]
    fn a_font_s_leading_stands_on_the_text_beside_an_object_not_on_the_object() {
        use crate::ir::{ImageData, ImageFormat, InlineObject, ObjectContent, Picture, Size};
        use crate::testing::patched;
        // Word's render of E-line-gap-object (#820): beside Times New Roman and Arial text, whose
        // fonts have a line gap, an object of 60 pt puts the baseline 60 pt below the line's
        // top, and one between the text's ascent and that ascent and the gap leaves the line
        // as tall as the text alone. The test font with a line gap of 300, at 10 pt: ascent
        // 9 pt, descent 2.5 pt, leading 1.5 pt.
        let book = book(vec![patched(minimal(), b"hhea", 8, &300i16.to_be_bytes())]);
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        for (object, height, baseline) in [
            (5.0, 13.0, 10.5),
            (10.0, 13.0, 10.5),
            (11.0, 13.5, 11.0),
            (60.0, 62.5, 60.0),
        ] {
            let paragraph = Paragraph::new(style).with_inlines([
                Inline::text("A", style),
                Inline::Object(InlineObject::new(
                    ObjectContent::Picture(Picture::new(image)),
                    Size::new(Pt(40.0), Pt(object)),
                )),
            ]);
            let layout = lay_out(
                &document,
                &paragraph,
                Pt(200.0),
                &mut fonts,
                &mut shaper,
                &Location::default(),
            );
            let line = layout.lines.first().expect("a line");
            assert!(
                (line.height.0 - height).abs() < 1e-6 && (line.baseline.0 - baseline).abs() < 1e-6,
                "{object} pt: {line:?}"
            );
        }
    }

    #[test]
    fn a_line_of_a_low_object_without_leading_is_as_tall_as_an_empty_one() {
        use crate::ir::{
            CompatFlag, DocumentSettings, ImageData, ImageFormat, InlineObject, ObjectContent,
            Picture, Size,
        };
        use crate::testing::patched;
        // Word's render of E-object-line-height-noleading-14 (#684): with `noLeading` the line
        // of a low picture is 12.29 pt in Liberation Sans 11 pt, as an empty one; with the
        // leading both are 12.65 pt. In mode 14 the empty line is the mark's, in mode 15 that
        // of the picture's run, and the 20 pt mark adds nothing. The test font with a line gap
        // of 300, at 10 pt: ascent 9 pt, descent 2.5 pt, leading 1.5 pt.
        let book = book(vec![patched(minimal(), b"hhea", 8, &300i16.to_be_bytes())]);
        for (mode, flags, empty) in [
            (CompatMode::Word2013, vec![], 13.0),
            (CompatMode::Word2010, vec![], 13.0),
            (CompatMode::Word2010, vec![CompatFlag::NoLeading], 11.5),
        ] {
            let mut document = Document::new(
                DocumentSettings::default()
                    .with_compat_mode(mode)
                    .with_compat_flags(flags.clone()),
            );
            let style = |size| {
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(size))
            };
            let (small, big) = (
                document.add_run_style(style(10.0)),
                document.add_run_style(style(20.0)),
            );
            let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
            let mut fonts = Fonts::new(&book);
            let mut shaper = Shaper::new();
            // Whatever its height, the picture stands at the line's bottom (#802).
            for (height, expected) in [
                (0.0, empty),
                (9.0, empty),
                (9.5, empty),
                (11.25, empty),
                (12.5, f64::max(empty, 12.5)),
                (14.0, 14.0),
            ] {
                let object = InlineObject::new(
                    ObjectContent::Picture(Picture::new(image)),
                    Size::new(Pt(40.0), Pt(height)),
                );
                let mark = if mode == CompatMode::Word2013 {
                    big
                } else {
                    small
                };
                let paragraph = Paragraph::new(mark)
                    .with_inlines([Inline::Object(object.with_style(Some(small)))]);
                let location = Location::default();
                let layout = lay_out(
                    &document,
                    &paragraph,
                    Pt(200.0),
                    &mut fonts,
                    &mut shaper,
                    &location,
                );
                let line = layout.lines.first().expect("a line");
                assert!(
                    (line.height.0 - expected).abs() < 1e-6
                        && (line.baseline.0 - expected).abs() < 1e-6
                        && line.descent == Pt(0.0),
                    "{mode:?}, {flags:?}, {height} pt: {line:?}"
                );
            }
        }
    }

    #[test]
    fn before_mode_15_only_the_mark_and_breaks_give_a_line_of_pictures_an_empty_line() {
        use crate::ir::{
            BreakClear, DocumentSettings, ImageData, ImageFormat, InlineObject, ObjectContent,
            Picture, Shape, ShapeGeometry, Size,
        };
        // Four pictures 40 pt wide and 5 pt high in a column of 100 pt, two to a line, or
        // each on a line that a break ends but the last, in runs and with a mark of the test
        // font, whose empty line is 11.5 pt at 10 pt and 23 pt at 20 pt. The break is 10 pt.
        let book = book(vec![minimal()]);
        let heights = |mode: CompatMode, (run, mark): (f64, f64), broken: bool, shape: bool| {
            let mut document = Document::new(DocumentSettings::default().with_compat_mode(mode));
            let mut style = |size: f64| {
                document.add_run_style(
                    RunStyle::default()
                        .with_fonts(RunFonts::new("Officewright Test"))
                        .with_size(Pt(size)),
                )
            };
            let (run, mark, small) = (style(run), style(mark), style(10.0));
            let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
            let mut inlines = Vec::new();
            for index in 0..4 {
                if broken && index > 0 {
                    inlines.push(Inline::line_break(BreakClear::None, small));
                }
                let content = if shape {
                    ObjectContent::Shape(Shape::new(ShapeGeometry::LineDown))
                } else {
                    ObjectContent::Picture(Picture::new(image))
                };
                let object = InlineObject::new(content, Size::new(Pt(40.0), Pt(5.0)));
                inlines.push(Inline::Object(object.with_style(Some(run))));
            }
            let layout = lay_out(
                &document,
                &Paragraph::new(mark).with_inlines(inlines),
                Pt(100.0),
                &mut Fonts::new(&book),
                &mut Shaper::new(),
                &Location::default(),
            );
            let heights: Vec<f64> = layout.lines.iter().map(|line| line.height.0).collect();
            // The pictures stand at the bottom of each line, in every mode.
            if !shape {
                let baselines: Vec<f64> = layout.lines.iter().map(|line| line.baseline.0).collect();
                assert_eq!(baselines, heights);
            }
            heights
        };
        let (old, new) = (CompatMode::Word2010, CompatMode::Word2013);
        // E-label-picture-line-14, case 37: the first line is as tall as its pictures. The
        // mark gives the last its empty line, whatever the runs (E-line-multiple-mixed-14,
        // cases 5 and 6).
        assert_eq!(heights(old, (20.0, 10.0), false, false), [5.0, 11.5]);
        assert_eq!(heights(old, (10.0, 20.0), false, false), [5.0, 23.0]);
        // Case 38: a break gives its line an empty line, here of its own font (a hypothesis).
        assert_eq!(
            heights(old, (20.0, 20.0), true, false),
            [11.5, 11.5, 11.5, 23.0]
        );
        // In mode 15 the runs give each line theirs (E-label-picture-line, cases 37 and 38;
        // E-line-multiple-mixed, cases 5 and 6).
        assert_eq!(heights(new, (20.0, 10.0), false, false), [23.0, 23.0]);
        assert_eq!(heights(new, (10.0, 20.0), false, false), [11.5, 11.5]);
        assert_eq!(heights(new, (20.0, 10.0), true, false), [23.0; 4]);
        // Lines and rules keep to that in every mode, a hypothesis.
        assert_eq!(heights(old, (20.0, 10.0), false, true), [23.0, 23.0]);
    }

    #[test]
    fn low_objects_stand_at_the_bottom_on_the_baseline_or_at_the_top_by_what_they_show() {
        use crate::ir::{
            ImageData, ImageFormat, InlineObject, ObjectContent, Picture, Shape, ShapeGeometry,
            Size, TextBox,
        };
        use crate::testing::patched;
        // Lines of objects alone in runs of the test font with a line gap of 300, at 10 pt:
        // ascent 9 pt, descent 2.5 pt, leading 1.5 pt, an empty line of 13 pt on whose baseline,
        // 10.5 pt down, text would stand.
        let book = book(vec![patched(minimal(), b"hhea", 8, &300i16.to_be_bytes())]);
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let object = |content: ObjectContent, height: f64| {
            InlineObject::new(content, Size::new(Pt(40.0), Pt(height))).with_style(Some(style))
        };
        let picture = |height| object(ObjectContent::Picture(Picture::new(image)), height);
        let shape = |height| {
            let shape = Shape::new(ShapeGeometry::LineDown);
            object(ObjectContent::Shape(shape), height)
        };
        let text_box = |height| object(ObjectContent::text_box(TextBox::new()), height);
        let vml_box = |height| text_box(height).with_raised_by_space_before(true);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        for (what, objects, height, baseline) in [
            // At the line's bottom: E-label-picture-line, cases 37 to 42, and
            // E-line-gap-object, case 60.
            ("pictures", vec![picture(5.0), picture(12.0)], 13.0, 13.0),
            ("a text box", vec![text_box(12.0)], 13.0, 13.0),
            // On the baseline: E-cut-lines-shapes, cases 1 and 3.
            ("a line", vec![shape(0.0)], 13.0, 10.5),
            ("a rule", vec![shape(1.5)], 13.0, 10.5),
            // At the line's top: E-line-gap-object, case 62, and, lower than the ascent, 16 pt
            // in a run of 20 pt, S3-0892 of the Word sweep, a case held out.
            ("a VML text box", vec![vml_box(12.0)], 13.0, 12.0),
            ("a low VML text box", vec![vml_box(5.0)], 13.0, 5.0),
            // Hypotheses.
            (
                "a VML text box and a picture",
                vec![vml_box(5.0), picture(3.0)],
                13.0,
                5.0,
            ),
            (
                "a VML text box and a line",
                vec![vml_box(5.0), shape(0.0)],
                13.0,
                10.5,
            ),
            (
                "a picture and a line",
                vec![picture(5.0), shape(0.0)],
                13.0,
                10.5,
            ),
            // Taller than the empty line, each gives the line its height.
            ("a tall VML text box", vec![vml_box(20.0)], 20.0, 20.0),
            (
                "a tall text box",
                vec![text_box(20.0), picture(5.0)],
                20.0,
                20.0,
            ),
        ] {
            let paragraph =
                Paragraph::new(style).with_inlines(objects.into_iter().map(Inline::Object));
            let layout = lay_out(
                &document,
                &paragraph,
                Pt(200.0),
                &mut fonts,
                &mut shaper,
                &Location::default(),
            );
            let line = layout.lines.first().expect("a line");
            assert!(
                (line.height.0 - height).abs() < 1e-6 && (line.baseline.0 - baseline).abs() < 1e-6,
                "{what}: {line:?}"
            );
        }
    }

    #[test]
    fn fills_lines_first_fit_with_spaces_hanging() {
        // "AA " is 14.5 pt; three words are 41 pt.
        let (layout, report) = lay(text("AA AA AA"), ParagraphProps::default(), 30.0);
        assert_eq!(widths(&layout), [26.5, 12.0]);
        let ends: Vec<LineEnd> = layout.lines.iter().map(|line| line.end).collect();
        assert_eq!(ends, [LineEnd::Wrap, LineEnd::Paragraph]);
        assert_eq!(layout.height(), Pt(23.0));
        assert!(report.is_empty());
        // A word longer than the line breaks after the last character that fits.
        let (layout, _) = lay(text("AAAAAAAAAA"), ParagraphProps::default(), 20.0);
        assert_eq!(widths(&layout), [18.0, 18.0, 18.0, 6.0]);
    }

    /// The test font with its glyph of `A` given no advance.
    fn with_a_of_no_width() -> Vec<u8> {
        // `hmtx` holds an advance and a side bearing for each glyph; `A` is glyph 2.
        crate::testing::patched(minimal(), b"hmtx", 8, &[0, 0])
    }

    /// The text of each line of `layout`.
    fn line_texts(layout: &ParagraphLayout) -> Vec<String> {
        let (text, _) = break_text(&layout.itemized);
        layout
            .lines
            .iter()
            .map(|line| text.get(line.range.clone()).unwrap_or("?").to_owned())
            .collect()
    }

    #[test]
    fn words_of_no_width_wrap_at_the_spaces_between_them() {
        use crate::ir::Alignment;
        // Issue #406: in a font that gives `A` no advance, a word must start before the
        // end of its line as a word of any width does, so the spaces between the words
        // wrap the lines. In 50 pt the 21st word starts at the end, after 20 spaces of
        // 2.5 pt, and the 22nd past it: 21 words to the first line, 19 to the second.
        // Nothing reaches past the end, so nothing is reported.
        let words = "AAAA ".repeat(40);
        for alignment in [Alignment::Start, Alignment::End] {
            let props = ParagraphProps::default().with_alignment(alignment);
            let make = |style| vec![Inline::text(words.as_str(), style)];
            let (layout, report) = lay_in(with_a_of_no_width(), make, props, 50.0);
            assert_eq!(
                line_texts(&layout),
                [words.get(..105).unwrap(), words.get(105..).unwrap()],
                "{alignment:?}"
            );
            assert_eq!(widths(&layout), [50.0, 45.0], "{alignment:?}");
            assert!(report.is_empty(), "{alignment:?}: {report:?}");
            // Every word is drawn within the column; only spaces hang past its end.
            for line in &layout.lines {
                for piece in &line.pieces {
                    let text = match &piece.kind {
                        PieceKind::Text { text, .. } => layout.itemized.text.get(text.clone()),
                        _ => None,
                    };
                    if text.is_some_and(|text| text.contains('A')) {
                        assert!(!piece.hanging, "{alignment:?}: {piece:?}");
                        assert!(piece.x.0 <= 50.0 + EPSILON, "{alignment:?}: {piece:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn characters_not_drawn_fit_after_spaces_that_hang() {
        // A word joiner and a zero width no-break space are not drawn, whatever their
        // font: after "AA" and spaces that hang past the end of the line, they stay on
        // the line, as a soft hyphen does, and the word after them, which no line may end
        // before, goes to the next. A character of no advance that is drawn starts the
        // next line instead (#406). 30 spaces are 75 pt; the column is 50 pt.
        let spaces = " ".repeat(30);
        for ch in ['\u{2060}', '\u{FEFF}'] {
            for font in [minimal(), with_a_of_no_width()] {
                let text = format!("AA{spaces}{ch}AA");
                let make = |style| vec![Inline::text(text.as_str(), style)];
                let (layout, _) = lay_in(font, make, ParagraphProps::default(), 50.0);
                let first = format!("AA{spaces}{ch}");
                assert_eq!(
                    line_texts(&layout),
                    [first.as_str(), "AA"],
                    "{:04X}",
                    u32::from(ch)
                );
            }
        }
        // `A` of no advance where the joiner was: it does not fit after the spaces.
        let text = format!("AA{spaces}AAA");
        let make = |style| vec![Inline::text(text.as_str(), style)];
        let (layout, _) = lay_in(with_a_of_no_width(), make, ParagraphProps::default(), 50.0);
        let first = format!("AA{spaces}");
        assert_eq!(line_texts(&layout), [first.as_str(), "AAA"]);
        // A cluster of a drawn character and a default ignorable one, `A` of no advance and
        // the variation selector U+FE0F, is drawn: it does not fit after the spaces either.
        let text = format!("AA{spaces}A\u{FE0F}");
        let make = |style| vec![Inline::text(text.as_str(), style)];
        let (layout, _) = lay_in(with_a_of_no_width(), make, ParagraphProps::default(), 50.0);
        assert_eq!(line_texts(&layout), [first.as_str(), "A\u{FE0F}"]);
    }

    #[test]
    fn a_word_of_no_width_is_text_before_a_tab_past_the_end() {
        use crate::ir::TabStop;
        // In Word 2013's mode a line ends before a tab to a start stop past its end once it
        // holds text that shows (`E-tab-margin`). A word of no advance is such text, as a
        // word of any width is: "AA", a tab to a stop at 30 pt and "AA" in 20 pt end their
        // first line before the tab in the test font and in the font that gives `A` no
        // advance. The tab reaches the end of the next line: the 12 pt word after it goes on
        // to a third line, the word of no advance starts at the end and stays.
        let props =
            ParagraphProps::default().with_tabs([TabStop::default().with_position(Pt(30.0))]);
        let cases = [
            (minimal(), &["AA", "\t", "AA"][..]),
            (with_a_of_no_width(), &["AA", "\tAA"][..]),
        ];
        for (font, lines) in cases {
            let make = |style| {
                vec![
                    Inline::text("AA", style),
                    Inline::tab(style),
                    Inline::text("AA", style),
                ]
            };
            let (layout, _) = lay_in_mode(font, CompatMode::Word2013, make, props.clone(), 20.0);
            assert_eq!(line_texts(&layout), lines);
        }
    }

    #[test]
    fn before_mode_15_a_stop_past_the_end_is_taken_only_outside_cells_and_boxes() {
        use crate::ir::{CompatMode, DocumentSettings, TabStop};
        // "A", a tab to the paragraph's own stop at 50 pt and "A" in a column 30 pt wide,
        // in mode 14: in the body the text after the tab goes to the stop, as in Word's
        // render of `E-tab-margin-alone-14`; in a table cell and a text box, which the
        // renders do not show, the tab reaches the end and the text wraps.
        let book = book(vec![minimal()]);
        let mut document =
            Document::new(DocumentSettings::default().with_compat_mode(CompatMode::Word2010));
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let paragraph = Paragraph::new(style)
            .with_props(
                ParagraphProps::default().with_tabs([TabStop::default().with_position(Pt(50.0))]),
            )
            .with_inlines([
                Inline::text("A", style),
                Inline::tab(style),
                Inline::text("A", style),
            ]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let location = Location::default();
        let itemized =
            crate::itemize::itemize(&document, paragraph.inlines(), &mut fonts, &location);
        let shaped =
            crate::itemize::shape_runs(&document, &itemized, &mut fonts, &mut shaper, &location);
        for (cell, in_box, lines) in [(false, false, 1), (true, false, 2), (false, true, 2)] {
            let input = Input {
                document: &document,
                paragraph: &paragraph,
                width: Pt(30.0),
                location: &location,
                cell,
                around: None,
                boxes: &[],
                in_box,
            };
            let laid = Breaker::new(input, &itemized, &shaped, &mut fonts, &mut shaper).lines();
            assert_eq!(laid.len(), lines, "cell {cell}, box {in_box}");
        }
    }

    #[test]
    fn undoing_a_splice_maps_an_end_by_its_place_in_the_text() {
        // "AAAA" in the test font: a unit per letter, at bytes 0, 1, 2 and 3.
        let book = book(vec![minimal()]);
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let paragraph = Paragraph::new(style).with_inlines([Inline::text("AAAA", style)]);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let location = Location::default();
        let itemized =
            crate::itemize::itemize(&document, paragraph.inlines(), &mut fonts, &location);
        let shaped =
            crate::itemize::shape_runs(&document, &itemized, &mut fonts, &mut shaper, &location);
        let input = Input {
            document: &document,
            paragraph: &paragraph,
            width: Pt(100.0),
            location: &location,
            cell: false,
            around: None,
            boxes: &[],
            in_box: false,
        };
        let starts = |breaker: &Breaker<'_, '_, '_>| -> Vec<usize> {
            breaker.units.iter().map(|unit| unit.range.start).collect()
        };
        let mut breaker = Breaker::new(input, &itemized, &shaped, &mut fonts, &mut shaper);
        assert_eq!(starts(&breaker), [0, 1, 2, 3]);
        // Shaped again, letters 1 to 3 became two units, as a ligature over 1 and 2
        // would make them: units at 0, 1 and 3.
        let splice_like = |breaker: &mut Breaker<'_, '_, '_>| {
            let mut joined = breaker.units.get(1).cloned().expect("a unit");
            joined.range = 1..3;
            let last = breaker.units.get(3).cloned().expect("a unit");
            let replaced: Vec<Unit> = breaker.units.splice(1..4, [joined, last]).collect();
            Splice {
                first: 1,
                len: 2,
                replaced,
            }
        };
        // An end before the splice stays; one inside it goes to the unit that starts
        // where it did (byte 3, now unit 3); one after it moves with the units.
        for (end, mapped) in [(1, 1), (2, 3), (3, 4)] {
            let splice = splice_like(&mut breaker);
            assert_eq!(starts(&breaker), [0, 1, 3]);
            assert_eq!(breaker.undo(splice, end), mapped, "end {end}");
            assert_eq!(starts(&breaker), [0, 1, 2, 3]);
        }
    }

    /// Lays out the inlines `make` gives for two run styles of the test font, at 10 and
    /// 30 pt (lines of 11.5 and 34.5 pt), in a column 260 wide whose start edge is at 0
    /// across the page, its first line at 0 down it, around `around`'s objects, with the
    /// lines `around` keeps. Returns the layout and the report's messages.
    fn lay_around(
        make: impl Fn(RunStyleId, RunStyleId) -> Vec<Inline>,
        exclusions: &[crate::wrap::Exclusion],
        kept: Vec<Kept>,
    ) -> (ParagraphLayout, Vec<String>) {
        lay_around_with(ParagraphProps::default(), make, exclusions, kept)
    }

    /// [`lay_around`] with the paragraph's `props`.
    fn lay_around_with(
        props: ParagraphProps,
        make: impl Fn(RunStyleId, RunStyleId) -> Vec<Inline>,
        exclusions: &[crate::wrap::Exclusion],
        kept: Vec<Kept>,
    ) -> (ParagraphLayout, Vec<String>) {
        let make = |small, big, _: &mut Document| make(small, big);
        lay_around_full((minimal(), props, make), exclusions, kept)
    }

    /// [`lay_around`] in `font`, a copy of the test font, with the paragraph's `props`,
    /// `make` adding what its inlines need to the document.
    fn lay_around_full(
        (font, props, make): (
            Vec<u8>,
            ParagraphProps,
            impl FnOnce(RunStyleId, RunStyleId, &mut Document) -> Vec<Inline>,
        ),
        exclusions: &[crate::wrap::Exclusion],
        kept: Vec<Kept>,
    ) -> (ParagraphLayout, Vec<String>) {
        let book = book(vec![font]);
        let mut document = Document::default();
        let [small, big] = [10.0, 30.0].map(|size| {
            document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(size)),
            )
        });
        let inlines = make(small, big, &mut document);
        let paragraph = Paragraph::new(small)
            .with_props(props)
            .with_inlines(inlines);
        let mut fonts = Fonts::new(&book);
        let mut shaper = Shaper::new();
        let location = Location::default();
        let around = Around {
            kept,
            exclusions,
            origin: (0.0, 0.0),
            estimate: 11.5,
        };
        let layout = crate::paragraph::lay_out_around(
            &document,
            (&paragraph, None),
            Pt(260.0),
            (&mut fonts, &mut shaper),
            (&location, None),
            &around,
        );
        let report = fonts.into_report();
        let messages = report
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect();
        (layout, messages)
    }

    /// An object at the column's start, 110 wide with its distances, from 30 to 100 down
    /// the page, wrapped square: the room beside it is from 110 to 260, 150 pt, which takes
    /// 4 words of 10 pt after `AA` of 30 pt (36 pt), where the column takes 9.
    fn object_from_30() -> [crate::wrap::Exclusion; 1] {
        [crate::wrap::Exclusion {
            top: 30.0,
            bottom: 100.0,
            left: 0.0,
            right: 110.0,
            side: Some(crate::ir::WrapSide::BothSides),
            outline: None,
        }]
    }

    fn words(count: usize) -> String {
        vec!["AAAA"; count].join(" ")
    }

    #[test]
    fn a_line_is_fitted_again_where_the_height_it_takes_meets_an_object() {
        // The second line, from 11.5 down, is fitted first as high as the first, which
        // meets nothing: but it starts with 30 pt text, which makes it reach down to 46,
        // past the object's top, so it is fitted again beside the object, where it is as
        // high, and the cut shaped again is undone.
        let (layout, messages) = lay_around(
            |small, big| {
                vec![
                    Inline::text(words(9) + " ", small),
                    Inline::text("AA", big),
                    Inline::text(" ".to_owned() + &words(9), small),
                ]
            },
            &object_from_30(),
            Vec::new(),
        );
        let rooms: Vec<_> = layout
            .lines
            .iter()
            .map(|line| (line.start.0, line.rooms(), line.height.0))
            .collect();
        let beside = vec![(Pt(110.0), Pt(260.0))];
        assert_eq!(
            rooms,
            [
                (0.0, Vec::new(), 11.5),
                (110.0, beside.clone(), 34.5),
                (110.0, beside, 11.5),
            ]
        );
        assert_eq!(widths(&layout), [236.0, 142.0, 130.0]);
        assert!(messages.is_empty(), "{messages:?}");
    }

    #[test]
    fn a_line_whose_room_changes_its_height_is_fitted_to_the_tallest_it_took() {
        // The second line ends with 30 pt text where it has the whole column, which makes
        // it reach the object; beside the object it holds 10 pt text only, which does not.
        // After the rounds it keeps the room of its tallest, beside the object, reported.
        let (layout, messages) = lay_around(
            |small, big| {
                vec![
                    Inline::text(words(9) + " " + &words(7) + " ", small),
                    Inline::text("AA", big),
                ]
            },
            &object_from_30(),
            Vec::new(),
        );
        let second = layout.lines.get(1).expect("a second line");
        assert_eq!(second.rooms(), [(Pt(110.0), Pt(260.0))]);
        assert_eq!(second.height, Pt(11.5));
        assert_eq!(
            messages,
            [
                "a line beside a floating object whose room changes its height is fitted to the \
              room of the tallest it took"
            ]
        );
    }

    #[test]
    fn lines_laid_out_before_stay_as_they_were() {
        // Thirty words: two lines of 9 above the object, then three beside it, of 5, 5 and
        // 2. Laid out again with its first three lines kept and nothing to go around, the
        // paragraph keeps them as they were, the third beside the object, and lays out the
        // 7 words left on one line of the whole column.
        let make = |small, _| vec![Inline::text(words(30), small)];
        let (before, _) = lay_around(make, &object_from_30(), Vec::new());
        assert_eq!(widths(&before), [236.0, 236.0, 130.0, 130.0, 50.5]);
        let kept: Vec<_> = before.lines.iter().take(3).map(Line::kept).collect();
        let (again, _) = lay_around(make, &[], kept);
        assert_eq!(again.lines.get(..3), before.lines.get(..3));
        let rooms: Vec<_> = again.lines.iter().map(Line::rooms).collect();
        let beside = vec![(Pt(110.0), Pt(260.0))];
        assert_eq!(rooms, [vec![], vec![], beside, vec![]]);
        assert_eq!(widths(&again), [236.0, 236.0, 130.0, 183.0]);
    }

    #[test]
    fn a_line_laid_out_before_keeps_the_objects_it_met_past_its_end() {
        use crate::ir::{TabKind, TabStop};

        // In mode 12, an object from 265 to 275 across, past the column's end at 260, and a
        // start stop at 270, over it (#741): the tab reaches the line's end, and the 2 words
        // after it go on the next line. Laid out again with its first line kept and nothing
        // to go around, the paragraph keeps that line as it was, the stop not taken, where
        // it would take the stop and keep the word after it.
        let props = ParagraphProps::default().with_tabs([TabStop::default()
            .with_position(Pt(270.0))
            .with_kind(TabKind::Start)]);
        let make = |small, _| {
            vec![
                Inline::text(words(2), small),
                Inline::tab(small),
                Inline::text(words(2), small),
            ]
        };
        let object = [crate::wrap::Exclusion {
            top: 0.0,
            bottom: 100.0,
            left: 265.0,
            right: 275.0,
            side: Some(crate::ir::WrapSide::BothSides),
            outline: None,
        }];
        let (before, _) = lay_around_with(props.clone(), make, &object, Vec::new());
        assert_eq!(widths(&before), [260.0, 50.5]);
        let first = before.lines.first().map(|line| line.objects.clone());
        assert_eq!(first, Some(vec![(Pt(265.0), Pt(275.0))]));
        let kept: Vec<_> = before.lines.iter().take(1).map(Line::kept).collect();
        let (again, _) = lay_around_with(props.clone(), make, &[], kept);
        assert_eq!(again.lines.get(..1), before.lines.get(..1));
        assert_eq!(widths(&again), [260.0, 50.5]);
        // Laid out with nothing to go around and no line kept, the tab takes the stop.
        let (alone, _) = lay_around_with(props, make, &[], Vec::new());
        assert_eq!(widths(&alone), [294.0, 24.0]);
    }

    /// An object from 100 to 160 across, from 0 to 100 down, wrapped square on both
    /// sides: the room beside it is from 0 to 100 and from 160 to 260, which take 3
    /// words of 10 pt each.
    fn object_in_the_middle() -> [crate::wrap::Exclusion; 1] {
        [crate::wrap::Exclusion {
            top: 0.0,
            bottom: 100.0,
            left: 100.0,
            right: 160.0,
            side: Some(crate::ir::WrapSide::BothSides),
            outline: None,
        }]
    }

    /// How far down each line of `layout` goes to get below what floats there.
    fn ways_down(layout: &ParagraphLayout) -> Vec<f64> {
        layout.lines.iter().map(|line| line.above.0).collect()
    }

    /// Where each part of `line` starts and ends: its first piece's start and its last
    /// piece's end that does not hang.
    fn part_extents(line: &Line) -> Vec<(f64, f64)> {
        line.part_pieces()
            .filter(|pieces| !pieces.is_empty())
            .map(|pieces| {
                let start = pieces.first().map_or(0.0, |piece| piece.x.0);
                let end = pieces
                    .iter()
                    .filter(|piece| !piece.hanging)
                    .map(|piece| piece.x.0 + piece.width.0)
                    .fold(start, f64::max);
                (start, end)
            })
            .collect()
    }

    #[test]
    fn the_parts_of_a_line_make_one_line_as_high_as_all_their_text() {
        // Three words of 10 pt fill the left part of the first line; the right part starts
        // with `AA` of 30 pt, and its 10 pt words, then the second line's left part holds
        // the rest. The first line is as high as its 30 pt text, both parts on its one
        // baseline, and the second starts below it, in parts too.
        let (layout, messages) = lay_around(
            |small, big| {
                vec![
                    Inline::text(words(3) + " ", small),
                    Inline::text("AA", big),
                    Inline::text(" ".to_owned() + &words(4), small),
                ]
            },
            &object_in_the_middle(),
            Vec::new(),
        );
        let (Some(first), Some(second)) = (layout.lines.first(), layout.lines.get(1)) else {
            panic!("two lines: {:?}", layout.lines);
        };
        let rooms = vec![(Pt(0.0), Pt(100.0)), (Pt(160.0), Pt(260.0))];
        assert_eq!(first.rooms(), rooms);
        assert_eq!((first.height, first.end), (Pt(34.5), LineEnd::Wrap));
        assert_eq!(part_extents(first), [(0.0, 77.0), (160.0, 249.0)]);
        // The first line's pieces are the left part's, then the right part's.
        let split = first.parts.first().map(|part| part.pieces.end);
        assert_eq!(split, first.parts.get(1).map(|part| part.pieces.start));
        assert_eq!(
            first.parts.get(1).map(|part| part.pieces.end),
            Some(first.pieces.len())
        );
        assert_eq!(first.width, Pt(249.0));
        // Its text: three words and a space, then `AA`, and a space, two words and a space.
        assert_eq!(first.range, 0..28);
        assert!(first.wraps());
        // `AA` of 30 pt and two words in the right part; two words left go on the second
        // line, 11.5 high, in its left part, its right part empty.
        assert_eq!(second.rooms(), rooms);
        assert_eq!(second.height, Pt(11.5));
        assert_eq!(part_extents(second), [(0.0, 50.5)]);
        assert!(
            second
                .parts
                .get(1)
                .is_some_and(|part| part.pieces.is_empty())
        );
        assert!(!second.wraps());
        assert_eq!(layout.height(), Pt(46.0));
        assert!(messages.is_empty(), "{messages:?}");
        // A line whose text goes on from its left part to its right part wraps, though the
        // paragraph ends there.
        let make = |small, _| vec![Inline::text(words(5), small)];
        let (layout, _) = lay_around(make, &object_in_the_middle(), Vec::new());
        let [line] = layout.lines.as_slice() else {
            panic!("one line: {:?}", layout.lines);
        };
        assert_eq!(line.end, LineEnd::Paragraph);
        assert!(line.wraps());
    }

    #[test]
    fn each_part_of_a_line_is_aligned_on_its_own() {
        // Justified, the parts of the first line beside the object, 3 words of 77 pt each,
        // reach the ends of their rooms, 100 and 260; the second line's, the paragraph's
        // last, is not justified. Centred, each part is centred in its room.
        let justified = ParagraphProps::default().with_alignment(Alignment::Both);
        let make = |small, _| vec![Inline::text(words(7), small)];
        let (layout, _) =
            lay_around_with(justified.clone(), make, &object_in_the_middle(), Vec::new());
        let extents: Vec<_> = layout.lines.iter().map(part_extents).collect();
        assert_eq!(
            extents,
            [vec![(0.0, 100.0), (160.0, 260.0)], vec![(0.0, 24.0)]]
        );
        // With 5 words, the first line's right part is the paragraph's last part: its 2
        // words keep their space, 50.5 pt, though the left part's are justified.
        let make = |small, _| vec![Inline::text(words(5), small)];
        let (layout, _) = lay_around_with(justified, make, &object_in_the_middle(), Vec::new());
        let extents: Vec<_> = layout.lines.iter().map(part_extents).collect();
        assert_eq!(extents, [vec![(0.0, 100.0), (160.0, 210.5)]]);
        let make = |small, _| vec![Inline::text(words(7), small)];
        let centred = ParagraphProps::default().with_alignment(Alignment::Center);
        let (layout, _) = lay_around_with(centred, make, &object_in_the_middle(), Vec::new());
        let extents: Vec<_> = layout.lines.iter().map(part_extents).collect();
        assert_eq!(
            extents,
            [vec![(11.5, 88.5), (171.5, 248.5)], vec![(38.0, 62.0)]]
        );
    }

    #[test]
    fn a_word_wider_than_a_part_goes_whole_to_a_later_part_or_below_the_object() {
        // A part of 25 pt left of the object does not hold a word of six letters, 36 pt: it
        // stays empty, and the word starts the part right of the object whole, with the
        // two words after it, where the line starts. The line wraps from the empty part to
        // the next, where Word would hyphenate (#671).
        let object = [crate::wrap::Exclusion {
            left: 25.0,
            ..object_in_the_middle()[0].clone()
        }];
        let make = |small, _| vec![Inline::text("AAAAAA ".to_owned() + &words(2), small)];
        let (layout, messages) = lay_around(make, &object, Vec::new());
        let [line] = layout.lines.as_slice() else {
            panic!("one line: {:?}", layout.lines);
        };
        assert_eq!(line.rooms(), [(Pt(0.0), Pt(25.0)), (Pt(160.0), Pt(260.0))]);
        assert_eq!(part_extents(line), [(160.0, 249.0)]);
        assert!(
            line.parts
                .first()
                .is_some_and(|part| part.pieces.is_empty())
        );
        assert_eq!((line.start, line.width), (Pt(160.0), Pt(89.0)));
        assert_eq!(line.end, LineEnd::Paragraph);
        assert!(line.wraps());
        assert!(messages.is_empty(), "{messages:?}");
        // A word of twenty letters, 120 pt, is wider than both parts: both stay empty, and
        // the line goes below the object, where the word fits.
        let make = |small, _| vec![Inline::text("A".repeat(20), small)];
        let (layout, messages) = lay_around(make, &object, Vec::new());
        let extents: Vec<_> = layout.lines.iter().map(part_extents).collect();
        assert_eq!(extents, [vec![(0.0, 120.0)]]);
        assert_eq!(ways_down(&layout), [100.0]);
        assert!(messages.is_empty(), "{messages:?}");
        // Two objects, from 100 to 120 and from 140 to 160, leave a part of 20 pt between
        // them: after 3 words in the left part, the fourth does not fit there, and goes
        // whole to the right part, the middle one empty.
        let band = |left: f64| crate::wrap::Exclusion {
            left,
            right: left + 20.0,
            ..object_in_the_middle()[0].clone()
        };
        let make = |small, _| vec![Inline::text(words(7), small)];
        let (layout, messages) = lay_around(make, &[band(100.0), band(140.0)], Vec::new());
        let first = layout.lines.first().expect("a line");
        assert_eq!(first.rooms().get(1), Some(&(Pt(120.0), Pt(140.0))));
        assert!(
            first
                .parts
                .get(1)
                .is_some_and(|part| part.pieces.is_empty())
        );
        let extents: Vec<_> = layout.lines.iter().map(part_extents).collect();
        assert_eq!(
            extents,
            [vec![(0.0, 77.0), (160.0, 237.0)], vec![(0.0, 24.0)]]
        );
        assert!(messages.is_empty(), "{messages:?}");
    }

    #[test]
    fn what_takes_no_room_at_the_start_of_a_part_goes_on_with_what_does_not_fit_there() {
        use crate::ir::{
            AnchoredObject, HorizontalAnchor, ImageData, ImageFormat, InlineObject, ObjectContent,
            Picture, Size, VerticalAnchor,
        };

        // An anchor, which takes no room, then an inline picture 50 wide, which the part of
        // 40 pt left of the object does not hold: the part stays empty, without the anchor,
        // and both start the part right of the object, at 160, the picture whole, with
        // nothing reported; the second line's left part takes the next word. With a hanging
        // indent of 170, the right part is still fitted as the paragraph's first line, which
        // starts at 0, and starts at its room, 160; the second line is between the indents,
        // past the object.
        let make = |small, _, document: &mut Document| {
            let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
            let content = || ObjectContent::Picture(Picture::new(image));
            let anchor = AnchoredObject::new(
                content(),
                Size::new(Pt(60.0), Pt(100.0)),
                HorizontalAnchor::default(),
                VerticalAnchor::default(),
            );
            let picture = InlineObject::new(content(), Size::new(Pt(50.0), Pt(10.0)));
            vec![
                Inline::anchored(anchor),
                Inline::Object(picture),
                Inline::text(" ".to_owned() + &words(5), small),
            ]
        };
        let object = [crate::wrap::Exclusion {
            left: 40.0,
            ..object_in_the_middle()[0].clone()
        }];
        // The first two pieces of each part: where each starts, how wide it is, and what it
        // is.
        let pieces = |line: &Line| -> Vec<Vec<(f64, f64, &str)>> {
            line.part_pieces()
                .map(|pieces| {
                    pieces
                        .iter()
                        .take(2)
                        .map(|piece| {
                            let kind = match piece.kind {
                                PieceKind::Object { height: None, .. } => "anchor",
                                PieceKind::Object { .. } => "picture",
                                _ => "other",
                            };
                            (piece.x.0, piece.width.0, kind)
                        })
                        .collect()
                })
                .collect()
        };
        let hanging = crate::ir::Indent::default()
            .with_start(Pt(170.0))
            .with_first_line(Pt(-170.0));
        for (indent, next) in [
            (crate::ir::Indent::default(), (0.0, 24.0)),
            (hanging, (170.0, 247.0)),
        ] {
            let start = 160.0;
            let props = ParagraphProps::default().with_indent(indent);
            let paragraph = (minimal(), props, make);
            let (layout, messages) = lay_around_full(paragraph, &object, Vec::new());
            let (Some(first), Some(second)) = (layout.lines.first(), layout.lines.get(1)) else {
                panic!("two lines: {:?}", layout.lines);
            };
            // The anchor and the picture, then a space and a word.
            assert_eq!(
                pieces(first),
                [
                    vec![],
                    vec![(start, 0.0, "anchor"), (start, 50.0, "picture")]
                ]
            );
            assert_eq!(part_extents(first), [(start, start + 76.5)]);
            assert_eq!(first.start, Pt(start));
            assert!(!first.overflow);
            assert_eq!(part_extents(second).first(), Some(&next));
            assert!(messages.is_empty(), "{messages:?}");
        }
    }

    #[test]
    fn a_piece_too_wide_for_the_parts_of_its_line_goes_below_the_object() {
        use crate::ir::{ImageData, ImageFormat, InlineObject, ObjectContent, Picture, Size};

        // An inline picture 120 wide, after a word in the left part: neither that part nor
        // the right one, 100 wide, holds it, and it goes on the next line, below the object,
        // where it fits (for an inline object a hypothesis, #662).
        let make = |small, _, document: &mut Document| {
            let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
            let picture = InlineObject::new(
                ObjectContent::Picture(Picture::new(image)),
                Size::new(Pt(120.0), Pt(10.0)),
            );
            vec![
                Inline::text("AAAA ", small),
                Inline::Object(picture),
                Inline::text(" AAAA", small),
            ]
        };
        let paragraph = (minimal(), ParagraphProps::default(), make);
        let (layout, messages) = lay_around_full(paragraph, &object_in_the_middle(), Vec::new());
        let first = layout.lines.first().expect("a line");
        assert_eq!(part_extents(first), [(0.0, 24.0)]);
        let second = layout.lines.get(1).expect("a second line");
        assert_eq!(part_extents(second), [(0.0, 146.5)]);
        assert_eq!(ways_down(&layout), [0.0, 100.0 - first.height.0]);
        assert!(!first.overflow);
        assert!(messages.is_empty(), "{messages:?}");
    }

    #[test]
    fn a_part_the_indent_narrows_below_the_least_room_still_takes_text() {
        // The column has 100 pt left of the object, past the least room of 18; a start
        // indent of 90 leaves 10 of them, where a letter of 6 pt goes (the Word sweep of
        // floating objects, rules b.2 and b.3, `S8-0828`).
        let indented = ParagraphProps::default()
            .with_indent(crate::ir::Indent::default().with_start(Pt(90.0)));
        let make = |small, _| vec![Inline::text("A A", small)];
        let (layout, _) = lay_around_with(indented, make, &object_in_the_middle(), Vec::new());
        let line = layout.lines.first().expect("a line");
        assert_eq!(line.rooms().first(), Some(&(Pt(90.0), Pt(100.0))));
        assert_eq!(part_extents(line).first(), Some(&(90.0, 96.0)));
    }

    #[test]
    fn the_first_line_indent_goes_in_the_first_part_and_tab_stops_count_from_the_column() {
        // A first line indented by 20 starts its left part there, and takes 3 words up to
        // 97; its right part, and the second line's left part, start at their rooms.
        let indented = ParagraphProps::default()
            .with_indent(crate::ir::Indent::default().with_first_line(Pt(20.0)));
        let make = |small, _| vec![Inline::text(words(7), small)];
        let (layout, _) = lay_around_with(indented, make, &object_in_the_middle(), Vec::new());
        let extents: Vec<_> = layout.lines.iter().map(part_extents).collect();
        assert_eq!(
            extents,
            [vec![(20.0, 97.0), (160.0, 237.0)], vec![(0.0, 24.0)]]
        );
        // A tab after the first word of the right part, at 184, goes to the next default
        // stop past it, every 36 pt from the column's start edge: 216.
        let make = |small, _| {
            vec![
                Inline::text(words(4), small),
                Inline::tab(small),
                Inline::text(words(3), small),
            ]
        };
        let (layout, _) = lay_around(make, &object_in_the_middle(), Vec::new());
        let first = layout.lines.first().expect("a line");
        let tab = first
            .pieces
            .iter()
            .find(|piece| matches!(piece.kind, PieceKind::Tab { .. }))
            .map(|piece| (piece.x.0, piece.x.0 + piece.width.0));
        assert_eq!(tab, Some((184.0, 216.0)));
        assert_eq!(part_extents(first), [(0.0, 77.0), (160.0, 240.0)]);
        // A hanging indent: the first line starts at 0, the others at 170. The first line's
        // right part is not its first part, and starts at the indent, past its room's start
        // at 160; the second line, between its indents, is past the object.
        let hanging = ParagraphProps::default().with_indent(
            crate::ir::Indent::default()
                .with_start(Pt(170.0))
                .with_first_line(Pt(-170.0)),
        );
        let make = |small, _| vec![Inline::text(words(9), small)];
        let (layout, _) = lay_around_with(hanging, make, &object_in_the_middle(), Vec::new());
        let extents: Vec<_> = layout.lines.iter().map(part_extents).collect();
        assert_eq!(
            extents,
            [vec![(0.0, 77.0), (170.0, 247.0)], vec![(170.0, 247.0)]]
        );
        assert!(
            layout
                .lines
                .get(1)
                .is_some_and(|line| line.parts.is_empty())
        );
    }

    #[test]
    fn lines_in_parts_laid_out_before_stay_as_they_were() {
        // Ten words beside the object: lines of 3 and 3, 3 and 1. Laid out again with its
        // first line kept and nothing to go around, the paragraph keeps it in its parts and
        // lays out the 4 words left on one line of the whole column.
        let make = |small, _| vec![Inline::text(words(10), small)];
        let (before, _) = lay_around(make, &object_in_the_middle(), Vec::new());
        let kept: Vec<_> = before.lines.iter().take(1).map(Line::kept).collect();
        assert_eq!(kept.first().map(|kept| kept.rooms.len()), Some(2));
        let (again, _) = lay_around(make, &[], kept);
        assert_eq!(again.lines.get(..1), before.lines.get(..1));
        let rooms: Vec<usize> = again.lines.iter().map(|line| line.parts.len()).collect();
        assert_eq!(rooms, [2, 0]);
        assert_eq!(widths(&again), [237.0, 103.5]);
    }

    #[test]
    fn a_line_is_fitted_again_until_its_room_settles() {
        // Two objects at different depths: the second line, from 11.5 down, fitted first
        // in the whole column as high as the first, ends with `AA` of 30 pt and reaches the
        // first object, from 26.5; beside it, from 60 to 180, it holds 15 pt text only and
        // reaches 28.75, past the first object's top but not the second's, from 41.5; so it
        // is fitted again in the room beside the first object alone, from 60 to 260, where
        // it is as high and settles, with no report: three rounds.
        let make = |small, big, document: &mut Document| {
            let middle = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(15.0)),
            );
            vec![
                Inline::text(words(9) + " ", small),
                Inline::text("AAAA", middle),
                Inline::text(" ".to_owned() + &words(6) + " ", small),
                Inline::text("AA", big),
                Inline::text(" ".to_owned() + &words(9), small),
            ]
        };
        let band = |(top, left, right): (f64, f64, f64)| crate::wrap::Exclusion {
            top,
            bottom: 100.0,
            left,
            right,
            side: Some(crate::ir::WrapSide::BothSides),
            outline: None,
        };
        let objects = [band((26.5, 0.0, 60.0)), band((41.5, 180.0, 260.0))];
        let paragraph = (minimal(), ParagraphProps::default(), make);
        let (layout, messages) = lay_around_full(paragraph, &objects, Vec::new());
        let second = layout.lines.get(1).expect("a second line");
        assert_eq!(second.rooms(), [(Pt(60.0), Pt(260.0))]);
        assert_eq!(second.height, Pt(17.25));
        assert!(messages.is_empty(), "{messages:?}");
    }

    #[test]
    fn the_cut_a_line_given_up_was_shaped_again_at_is_put_back() {
        // In the test font with a space kerned 1 pt closer to the `A` after it, the second
        // line is fitted first in the whole column: `AA` of 30 pt and 8 words, its end at
        // the space before the ninth, where the run is shaped again on each side. Too high
        // for the room it took, it is fitted again beside the object, `AA` and 4 words, and
        // the cut after the eighth word is put back: the third line, beside the object too,
        // holds the 5 words left with each of their 4 spaces kerned, 126 pt, as a line that
        // never met that cut (127 with the space before the ninth word shaped apart).
        let make = |_, _, document: &mut Document| {
            let [small, big] = [10.0, 30.0].map(|size| {
                document.add_run_style(
                    RunStyle::default()
                        .with_fonts(RunFonts::new("Officewright Test"))
                        .with_size(Pt(size))
                        .with_kern_min(Some(Pt(1.0))),
                )
            });
            vec![
                Inline::text(words(9) + " ", small),
                Inline::text("AA", big),
                Inline::text(" ".to_owned() + &words(9), small),
            ]
        };
        let font = crate::testing::with_kerned_space(minimal(), -100);
        let paragraph = (font, ParagraphProps::default(), make);
        let (layout, messages) = lay_around_full(paragraph, &object_from_30(), Vec::new());
        // 9 words with 8 kerned spaces; `AA` and 4 words, each after a kerned space; and 5
        // words with 4.
        assert_eq!(widths(&layout), [228.0, 138.0, 126.0]);
        let third = layout.lines.get(2).map(|line| (line.rooms(), line.start));
        assert_eq!(third, Some((vec![(Pt(110.0), Pt(260.0))], Pt(110.0))));
        assert!(messages.is_empty(), "{messages:?}");
    }

    #[test]
    fn the_cuts_of_every_part_of_a_line_given_up_are_put_back() {
        // In the test font with a space kerned 1 pt closer to the `A` after it, the first
        // line, `AA` of 30 pt then words of 10 pt, is fitted first as high as 11.5, beside
        // the object from 100 to 160 alone: in parts from 0 to 100 and from 160 to 260, each
        // ending at a space where the run is shaped again on each side. As high as its 30 pt
        // text, 34.5, it meets the object from 0 to 30, from 30 down, and is fitted again
        // from 30 to 100 and from 160 to 260. Both cuts of the round given up are put back,
        // the last first: the spaces before the cuts the lines end at now are kerned, as in
        // lines that never met those cuts. With the first round's left cut kept, the space
        // after the right part's first word would be shaped apart, 1 pt wider, and the
        // right part end at 236; with its right cut kept, the second line's left part would
        // end at 80.5.
        let make = |_, _, document: &mut Document| {
            let [small, big] = [10.0, 30.0].map(|size| {
                document.add_run_style(
                    RunStyle::default()
                        .with_fonts(RunFonts::new("Officewright Test"))
                        .with_size(Pt(size))
                        .with_kern_min(Some(Pt(1.0))),
                )
            });
            vec![
                Inline::text("AA", big),
                Inline::text(" ".to_owned() + &words(20), small),
            ]
        };
        let band = |(left, right, top): (f64, f64, f64)| crate::wrap::Exclusion {
            top,
            bottom: 200.0,
            left,
            right,
            side: Some(crate::ir::WrapSide::BothSides),
            outline: None,
        };
        let objects = [band((100.0, 160.0, 0.0)), band((0.0, 30.0, 30.0))];
        let font = crate::testing::with_kerned_space(minimal(), -100);
        let paragraph = (font, ParagraphProps::default(), make);
        let (layout, messages) = lay_around_full(paragraph, &objects, Vec::new());
        let (Some(first), Some(second)) = (layout.lines.first(), layout.lines.get(1)) else {
            panic!("two lines: {:?}", layout.lines);
        };
        let rooms = [(Pt(30.0), Pt(100.0)), (Pt(160.0), Pt(260.0))];
        assert_eq!((first.rooms(), first.height), (rooms.to_vec(), Pt(34.5)));
        // `AA` and a word after a kerned space; three words with two.
        assert_eq!(part_extents(first), [(30.0, 91.5), (160.0, 235.0)]);
        // Two words with one.
        assert_eq!(second.rooms(), rooms);
        assert_eq!(part_extents(second).first(), Some(&(30.0, 79.5)));
        assert!(messages.is_empty(), "{messages:?}");
    }

    #[test]
    fn the_indents_hold_beside_an_object_where_they_are_past_its_room() {
        // Indents of 120 at the start and 30 at the end: beside the object, whose room is
        // from 110 to 260, the lines go from 120 to 230, and take 4 words, not the 5 the
        // room would.
        let indented = ParagraphProps::default().with_indent(
            crate::ir::Indent::default()
                .with_start(Pt(120.0))
                .with_end(Pt(30.0)),
        );
        let make = |small, _, _: &mut Document| vec![Inline::text(words(12), small)];
        let paragraph = (minimal(), indented, make);
        let (layout, _) = lay_around_full(paragraph, &object_from_30(), Vec::new());
        let lines: Vec<(f64, f64, f64)> = layout
            .lines
            .iter()
            .map(|line| (line.start.0, line.end_edge.0, line.width.0))
            .collect();
        assert_eq!(lines, [(120.0, 230.0, 103.5); 3]);
    }

    #[test]
    fn the_room_above_a_line_counts_in_the_paragraph_and_stays_with_a_kept_line() {
        // An object wrapped top and bottom from 30 to 100: the third line, from 23, meets
        // it and goes below it, 77 pt lower. The paragraph's height counts that room, and
        // laid out again with its first three lines kept, the third keeps it.
        let below = [crate::wrap::Exclusion {
            side: None,
            ..object_from_30()[0].clone()
        }];
        let make = |small, _| vec![Inline::text(words(30), small)];
        let (layout, _) = lay_around(make, &below, Vec::new());
        let above: Vec<f64> = layout.lines.iter().map(|line| line.above.0).collect();
        assert_eq!(above, [0.0, 0.0, 77.0, 0.0]);
        assert_eq!(layout.height(), Pt(4.0 * 11.5 + 77.0));
        let kept = layout.lines.iter().take(3).map(Line::kept).collect();
        let (again, _) = lay_around(make, &[], kept);
        assert_eq!(again.lines.get(2).map(|line| line.above), Some(Pt(77.0)));
        assert_eq!(again.height(), layout.height());
    }

    #[test]
    fn heights_follow_the_line_spacing() {
        let measure = |line| {
            let props = ParagraphProps::default().with_spacing(Spacing::default().with_line(line));
            let (layout, report) = lay(text("A"), props, 100.0);
            let line = layout.lines.first().cloned().expect("a line");
            let round = |pt: Pt| (pt.0 * 1e6).round() / 1e6;
            (
                round(line.height),
                round(line.baseline),
                round(line.below_text),
                report.len(),
            )
        };
        // Single: 11.5 pt, the baseline 9 pt down.
        assert_eq!(measure(LineSpacing::Multiple(1.0)), (11.5, 9.0, 0.0, 0));
        // Double: the room goes below the text, where it may reach past the bottom of
        // the body.
        assert_eq!(measure(LineSpacing::Multiple(2.0)), (23.0, 9.0, 11.5, 0));
        // Half: the line shrinks whole.
        assert_eq!(measure(LineSpacing::Multiple(0.5)), (5.75, 4.5, 0.0, 0));
        // Exactly 20 pt: the baseline at 80 %.
        assert_eq!(measure(LineSpacing::Exact(Pt(20.0))), (20.0, 16.0, 0.0, 0));
        // At least 20 pt: the room goes above the text; less than single does nothing.
        assert_eq!(
            measure(LineSpacing::AtLeast(Pt(20.0))),
            (20.0, 17.5, 0.0, 0)
        );
        assert_eq!(measure(LineSpacing::AtLeast(Pt(5.0))), (11.5, 9.0, 0.0, 0));
        // No height at all: single lines, reported.
        assert_eq!(measure(LineSpacing::Exact(Pt(0.0))), (11.5, 9.0, 0.0, 1));
        assert_eq!(measure(LineSpacing::Multiple(-1.0)), (11.5, 9.0, 0.0, 1));
    }

    /// An absolute position tab to `alignment` of `base`, with a dot leader.
    fn position_tab(
        alignment: PositionTabAlignment,
        base: PositionTabBase,
        style: RunStyleId,
    ) -> Inline {
        let tab = PositionTab::default()
            .with_alignment(alignment)
            .with_base(base)
            .with_leader(TabLeader::Dot);
        Inline::position_tab(tab, style)
    }

    /// Where the pieces of each line start and end.
    fn extents(layout: &ParagraphLayout) -> Vec<Vec<(f64, f64)>> {
        let extent = |piece: &Piece| (piece.x.0, piece.x.0 + piece.width.0);
        let line = |line: &Line| line.pieces.iter().map(extent).collect();
        layout.lines.iter().map(line).collect()
    }

    #[test]
    fn a_position_tab_goes_to_its_place_whatever_the_tab_stops() {
        use crate::ir::{Indent, TabStop};
        use PositionTabAlignment::{Center, End};
        // "A", a tab to the middle, "AA", a tab to the end and "A", in the column of `E-ptab`,
        // 468 pt wide, with the indents of its cases 02a and 02b, 72 and 36 pt, and a tab stop
        // at 90 pt, which moves nothing.
        let indent = Indent::default().with_start(Pt(72.0));
        let props = ParagraphProps::default()
            .with_indent(indent.with_end(Pt(36.0)))
            .with_tabs([TabStop::default().with_position(Pt(90.0))]);
        let make = |base| {
            move |style| {
                vec![
                    Inline::text("A", style),
                    position_tab(Center, base, style),
                    Inline::text("AA", style),
                    position_tab(End, base, style),
                    Inline::text("A", style),
                ]
            }
        };
        // The middle is that of the column's edges, 234, or between the start indent and the
        // column's edge, 270; the text at the end is before the end indent, at 432, for both.
        for (base, middle) in [
            (PositionTabBase::Margins, 234.0),
            (PositionTabBase::Indents, 270.0),
        ] {
            let places = |end: f64| {
                [
                    (72.0, 78.0),
                    (78.0, middle - 6.0),
                    (middle - 6.0, middle + 6.0),
                    (middle + 6.0, end - 6.0),
                    (end - 6.0, end),
                ]
            };
            for mode in [CompatMode::Word2007, CompatMode::Word2013] {
                let (layout, _) = lay_in_mode(minimal(), mode, make(base), props.clone(), 468.0);
                assert_eq!(extents(&layout), [places(432.0)], "{base:?}, {mode:?}");
                // An end indent past the column's edge moves neither place.
                let out = props.clone().with_indent(indent.with_end(Pt(-36.0)));
                let (layout, _) = lay_in_mode(minimal(), mode, make(base), out, 468.0);
                assert_eq!(extents(&layout), [places(468.0)], "{base:?}, {mode:?}");
            }
            let (layout, _) = lay(make(base), props.clone(), 468.0);
            let leaders = layout.lines.iter().flat_map(|line| &line.pieces);
            let leaders = leaders.filter(|piece| {
                matches!(
                    piece.kind,
                    PieceKind::Tab {
                        leader: TabLeader::Dot,
                        ..
                    }
                )
            });
            assert_eq!(leaders.count(), 2);
        }
        // Text the place leaves no room for goes on where the text before the tab ends:
        // 36 pt before the middle at 50, and 48 after it, half of which is 24.
        let wide = |style| {
            vec![
                Inline::text("AAAAAA", style),
                position_tab(Center, PositionTabBase::Margins, style),
                Inline::text("AAAAAAAA", style),
            ]
        };
        let (layout, _) = lay(wide, ParagraphProps::default(), 100.0);
        assert_eq!(
            extents(&layout),
            [[(0.0, 36.0), (36.0, 36.0), (36.0, 84.0)]]
        );
    }

    #[test]
    fn a_position_tab_past_its_place_goes_to_it_on_the_next_line() {
        use crate::ir::Indent;
        use PositionTabAlignment::{Center, Start};
        use PositionTabBase::{Indents, Margins};
        // ECMA-376 Part 1, §17.3.3.23, with no place in the text where a line may end.
        let after = |before: &'static str, alignment, base, indent: f64| {
            let props =
                ParagraphProps::default().with_indent(Indent::default().with_start(Pt(indent)));
            let make = move |style| {
                vec![
                    Inline::text(before, style),
                    position_tab(alignment, base, style),
                    Inline::text("A", style),
                ]
            };
            lay(make, props, 60.0).0
        };
        // Past the middle at 30.
        let layout = after("AAAAAA", Center, Margins, 0.0);
        assert_eq!(line_texts(&layout), ["AAAAAA", "\tA"]);
        assert_eq!(
            extents(&layout),
            [vec![(0.0, 36.0)], vec![(0.0, 27.0), (27.0, 33.0)]]
        );
        // At the middle the tab stays, and takes no room.
        let layout = after("AAAAA", Center, Margins, 0.0);
        assert_eq!(line_texts(&layout), ["AAAAA\tA"]);
        assert_eq!(
            extents(&layout),
            [[(0.0, 30.0), (30.0, 30.0), (30.0, 36.0)]]
        );
        // Past the start, on the line after as well when the paragraph is indented: the
        // tab goes no farther down, and takes no room.
        let layout = after("A", Start, Margins, 10.0);
        assert_eq!(line_texts(&layout), ["A", "\tA"]);
        assert_eq!(
            extents(&layout),
            [vec![(10.0, 16.0)], vec![(10.0, 10.0), (10.0, 16.0)]]
        );
        // So it is with spaces before it, and with nothing before it.
        assert_eq!(line_texts(&after(" ", Start, Indents, 10.0)), [" ", "\tA"]);
        assert_eq!(line_texts(&after("", Start, Margins, 10.0)), ["\tA"]);
    }

    #[test]
    fn a_tab_to_a_stop_past_the_end_starts_the_next_line_after_a_position_tab() {
        use crate::ir::TabStop;
        // As after another tab (`E-tab-margin`), in Word 2013 and later: a tab to the
        // middle at 30, then one to the stop at 80, past the end at 60, which goes to the
        // stop at 30 on the next line.
        let stops = [30.0, 80.0].map(|at| TabStop::default().with_position(Pt(at)));
        let props = ParagraphProps::default().with_tabs(stops);
        for absolute in [true, false] {
            let make = |style| {
                let first = if absolute {
                    position_tab(
                        PositionTabAlignment::Center,
                        PositionTabBase::Margins,
                        style,
                    )
                } else {
                    Inline::tab(style)
                };
                vec![first, Inline::tab(style), Inline::text("A", style)]
            };
            let (layout, _) =
                lay_in_mode(minimal(), CompatMode::Word2013, make, props.clone(), 60.0);
            assert_eq!(line_texts(&layout), ["\t", "\tA"], "{absolute}");
        }
    }

    #[test]
    fn a_position_tab_leaves_the_end_of_its_line_at_the_end_indent() {
        use crate::ir::Indent;
        use PositionTabAlignment::Start;
        // A column of 60 pt with an end indent of 20: after the tab two words, 26.5 pt wide,
        // fit up to 40, as on the lines after it, and a third does not.
        let props = ParagraphProps::default().with_indent(Indent::default().with_end(Pt(20.0)));
        for base in [PositionTabBase::Margins, PositionTabBase::Indents] {
            let make = |style| {
                vec![
                    position_tab(Start, base, style),
                    Inline::text("AA AA AA AA AA", style),
                ]
            };
            let (layout, _) = lay(make, props.clone(), 60.0);
            assert_eq!(
                line_texts(&layout),
                ["\tAA AA ", "AA AA ", "AA"],
                "{base:?}"
            );
        }
    }

    #[test]
    fn the_spaces_a_line_wraps_at_hang_past_the_text_at_a_position_tab() {
        use crate::ir::TabStop;
        use PositionTabAlignment::{Center, End};
        // As in `E-ptab`, case 05b: "AAA", a tab and "AA  " in a column of 60 pt, which has no
        // room for the word of 48 pt after them.
        let lay = |alignment: Option<PositionTabAlignment>, text: &'static str| {
            let make = move |style| {
                let tab = alignment.map(|to| position_tab(to, PositionTabBase::Margins, style));
                let mut inlines = vec![
                    Inline::text("AAA", style),
                    tab.unwrap_or_else(|| Inline::tab(style)),
                ];
                for (index, text) in text.split('\t').enumerate() {
                    inlines.extend((index > 0).then(|| Inline::tab(style)));
                    inlines.push(Inline::text(text, style));
                }
                inlines
            };
            let stop = TabStop::default().with_position(Pt(60.0));
            let props = ParagraphProps::default().with_tabs([stop.with_kind(TabKind::End)]);
            let mut lines = extents(&lay(make, props, 60.0).0);
            lines.truncate(1);
            lines
        };
        let wraps = "AA  AAAAAAAA";
        assert_eq!(
            lay(Some(End), wraps),
            [[(0.0, 18.0), (18.0, 48.0), (48.0, 60.0), (60.0, 65.0)]]
        );
        assert_eq!(
            lay(Some(Center), wraps),
            [[(0.0, 18.0), (18.0, 24.0), (24.0, 36.0), (36.0, 41.0)]]
        );
        // After an ordinary tab they take room before the stop, as they do at the end of the
        // paragraph after either tab.
        let inside = [[(0.0, 18.0), (18.0, 43.0), (43.0, 55.0), (55.0, 60.0)]];
        assert_eq!(lay(None, wraps), inside);
        assert_eq!(lay(None, "AA  "), inside);
        assert_eq!(lay(Some(End), "AA  "), inside);
        // Only those the line wraps at hang, not those before an ordinary tab on it.
        assert_eq!(
            lay(Some(Center), "AA  \tA AAAAAAAA"),
            [[
                (0.0, 18.0),
                (18.0, 21.5),
                (21.5, 38.5),
                (38.5, 51.5),
                (51.5, 57.5),
                (57.5, 60.0)
            ]]
        );
    }

    #[test]
    fn a_position_tab_to_the_start_moves_with_its_centred_or_end_aligned_line() {
        // LibreOffice's `ptab.docx`: an end-aligned footer whose page number, after a tab to
        // the start margin that its line has passed, stands at the end margin.
        for (alignment, first, second) in [
            (Alignment::Start, 0.0, 0.0),
            (Alignment::Center, 24.0, 27.0),
            (Alignment::End, 48.0, 54.0),
        ] {
            let props = ParagraphProps::default().with_alignment(alignment);
            let make = |style| {
                vec![
                    Inline::text("AA", style),
                    position_tab(PositionTabAlignment::Start, PositionTabBase::Margins, style),
                    Inline::text("A", style),
                ]
            };
            let (layout, _) = lay(make, props, 60.0);
            assert_eq!(
                extents(&layout),
                [
                    vec![(first, first + 12.0)],
                    vec![(second, second), (second, second + 6.0)]
                ],
                "{alignment:?}"
            );
        }
    }

    #[test]
    fn a_position_tab_keeps_its_place_in_a_centred_or_end_aligned_paragraph() {
        for alignment in [Alignment::Start, Alignment::Center, Alignment::End] {
            let props = ParagraphProps::default().with_alignment(alignment);
            let make = |style| {
                vec![
                    Inline::text("A", style),
                    position_tab(
                        PositionTabAlignment::Center,
                        PositionTabBase::Margins,
                        style,
                    ),
                    Inline::text("AA", style),
                ]
            };
            let (layout, _) = lay(make, props, 100.0);
            assert_eq!(
                extents(&layout),
                [[(0.0, 6.0), (6.0, 44.0), (44.0, 56.0)]],
                "{alignment:?}"
            );
        }
    }

    #[test]
    fn a_position_tab_goes_to_the_part_beside_an_object_that_holds_its_place() {
        use PositionTabAlignment::{Center, End};
        let make = |alignment| {
            move |small, _| {
                vec![
                    Inline::text("A", small),
                    position_tab(alignment, PositionTabBase::Margins, small),
                    Inline::text("A", small),
                ]
            }
        };
        // The object leaves 0 to 100 and 160 to 260: the end is the right part's.
        let (layout, _) = lay_around(make(End), &object_in_the_middle(), Vec::new());
        assert_eq!(
            extents(&layout),
            [[(0.0, 6.0), (160.0, 254.0), (254.0, 260.0)]]
        );
        // The middle, at 130, is behind it: past it, the text starts the right part.
        let (layout, _) = lay_around(make(Center), &object_in_the_middle(), Vec::new());
        assert_eq!(
            extents(&layout),
            [[(0.0, 6.0), (160.0, 160.0), (160.0, 166.0)]]
        );
        // An object at the end of the column leaves 0 to 160, which the tab goes to.
        let at_the_end = [crate::wrap::Exclusion {
            left: 160.0,
            right: 260.0,
            ..object_in_the_middle()[0].clone()
        }];
        let (layout, _) = lay_around(make(End), &at_the_end, Vec::new());
        assert_eq!(
            extents(&layout),
            [[(0.0, 6.0), (6.0, 154.0), (154.0, 160.0)]]
        );
        // A place in the left part stays there, at the start of the line too.
        let start = |small, _| {
            vec![
                position_tab(PositionTabAlignment::Start, PositionTabBase::Margins, small),
                Inline::text("A", small),
            ]
        };
        let (layout, _) = lay_around(start, &object_in_the_middle(), Vec::new());
        assert_eq!(extents(&layout), [[(0.0, 0.0), (0.0, 6.0)]]);
        // The line ends at the end indent of 30 beside an object that stands in the indent, and
        // at one that starts before it; one at the column's start leaves the end as it is.
        for (left, right, starts, ends) in [
            (240.0, 260.0, 0.0, 230.0),
            (220.0, 260.0, 0.0, 220.0),
            (0.0, 40.0, 40.0, 230.0),
        ] {
            let beside = [crate::wrap::Exclusion {
                left,
                right,
                ..object_in_the_middle()[0].clone()
            }];
            let indent = crate::ir::Indent::default().with_end(Pt(30.0));
            let indented = ParagraphProps::default().with_indent(indent);
            let (layout, _) = lay_around_with(indented, make(End), &beside, Vec::new());
            let text = starts + 6.0;
            let places = [[(starts, text), (text, ends - 6.0), (ends - 6.0, ends)]];
            assert_eq!(extents(&layout), places);
        }
    }

    #[test]
    fn beside_an_object_a_position_tab_past_its_place_goes_to_the_next_line() {
        use PositionTabAlignment::{Center, Start};
        let beside = |left, right| crate::wrap::Exclusion {
            left,
            right,
            ..object_in_the_middle()[0].clone()
        };
        let lay = |before: &'static str, alignment, objects: &[crate::wrap::Exclusion]| {
            let make = move |small, _| {
                vec![
                    Inline::text(before, small),
                    position_tab(alignment, PositionTabBase::Margins, small),
                    Inline::text("A", small),
                ]
            };
            lay_around(make, objects, Vec::new()).0
        };
        // Past the start in the left part of two: not on to the right one.
        let layout = lay("AAAAA", Start, &[beside(100.0, 160.0)]);
        assert_eq!(
            extents(&layout),
            [vec![(0.0, 30.0)], vec![(0.0, 0.0), (0.0, 6.0)]]
        );
        // Past the middle at 130, in a left part up to 200.
        let layout = lay("AAAAAAAAAAAAAAAAAAAAAAA", Center, &[beside(200.0, 230.0)]);
        assert_eq!(
            extents(&layout),
            [vec![(0.0, 138.0)], vec![(0.0, 127.0), (127.0, 133.0)]]
        );
        // Past the start in the second part of three, 130 to 190, that the fourth word goes
        // on in: not on to the third.
        let objects = [beside(100.0, 130.0), beside(190.0, 220.0)];
        let layout = lay("AAAA AAAA AAAA AAAA", Start, &objects);
        assert_eq!(line_texts(&layout), ["AAAA AAAA AAAA AAAA", "\tA"]);
        assert_eq!(
            layout.lines.iter().map(part_extents).collect::<Vec<_>>(),
            [vec![(0.0, 77.0), (130.0, 154.0)], vec![(0.0, 6.0)]]
        );
    }

    #[test]
    fn a_position_tab_before_a_word_too_wide_for_a_part_goes_on_with_it() {
        // A tab to the start, and a word of 120 pt that no line may end before (a word
        // joiner starts it): the parts beside the object stay empty, though the left one
        // holds the tab's place, and the line below it takes both.
        let make = |small, _| {
            vec![
                position_tab(PositionTabAlignment::Start, PositionTabBase::Margins, small),
                Inline::text("\u{2060}AAAAAAAAAAAAAAAAAAAA", small),
            ]
        };
        let (layout, _) = lay_around(make, &object_in_the_middle(), Vec::new());
        let parts: Vec<_> = layout.lines.iter().map(part_extents).collect();
        assert_eq!(parts, [vec![(0.0, 120.0)]]);
        assert_eq!(ways_down(&layout), [100.0]);
    }

    #[test]
    fn a_position_tab_gives_its_line_no_height() {
        // A tab of 30 pt between texts of 10: a line of 11.5 pt, as with an ordinary tab.
        let make = |small, big| {
            vec![
                Inline::text("A", small),
                position_tab(PositionTabAlignment::End, PositionTabBase::Margins, big),
                Inline::text("A", small),
            ]
        };
        let (layout, _) = lay_around(make, &[], Vec::new());
        let heights: Vec<f64> = layout.lines.iter().map(|line| line.height.0).collect();
        assert_eq!(heights, [11.5]);
    }

    #[test]
    fn multiple_line_spacing_grows_the_text_of_a_line_and_not_its_picture() {
        use crate::ir::{
            CompatFlag, DocumentSettings, ImageData, ImageFormat, InlineObject, ObjectContent,
            Picture, Size,
        };
        use crate::testing::patched;
        // Word's render of form-gsa-dira-dias-template (#795): the line of a picture 71 pt
        // tall, spaced 1.15, is 0.15 of an empty line taller than the picture. The test font
        // at 10 pt with a line gap of 300: ascent 9 pt, descent 2.5 pt, leading 1.5 pt.
        let book = book(vec![patched(minimal(), b"hhea", 8, &300i16.to_be_bytes())]);
        let measure = |flags: Vec<CompatFlag>, picture: f64, text: bool, factor: f64| {
            let mut document = Document::new(DocumentSettings::default().with_compat_flags(flags));
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0)),
            );
            let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
            let object = InlineObject::new(
                ObjectContent::Picture(Picture::new(image)),
                Size::new(Pt(40.0), Pt(picture)),
            );
            let mut inlines = vec![Inline::Object(object.with_style(Some(style)))];
            inlines.extend(text.then(|| Inline::text("A", style)));
            let spacing = Spacing::default().with_line(LineSpacing::Multiple(factor));
            let paragraph = Paragraph::new(style)
                .with_props(ParagraphProps::default().with_spacing(spacing))
                .with_inlines(inlines);
            let mut fonts = Fonts::new(&book);
            let layout = lay_out(
                &document,
                &paragraph,
                Pt(200.0),
                &mut fonts,
                &mut Shaper::new(),
                &Location::default(),
            );
            let line = layout.lines.first().cloned().expect("a line");
            let round = |pt: Pt| (pt.0 * 1e6).round() / 1e6;
            (
                round(line.height),
                round(line.baseline),
                round(line.below_text),
            )
        };
        let no_leading = || vec![CompatFlag::NoLeading];
        // A picture alone: the room is that of the empty line, 13 pt, or 11.5 pt without
        // leading, whether the picture is taller or lower than it, and it goes below the
        // picture, which stands at the bottom of the empty line (E-line-multiple-picture).
        assert_eq!(measure(vec![], 30.0, false, 1.5), (36.5, 30.0, 6.5));
        assert_eq!(measure(no_leading(), 30.0, false, 1.5), (35.75, 30.0, 5.75));
        assert_eq!(measure(vec![], 12.0, false, 2.0), (26.0, 13.0, 13.0));
        assert_eq!(measure(vec![], 5.0, false, 2.0), (26.0, 13.0, 13.0));
        // Beside text, that of the text with its leading (a hypothesis for the leading: Word's
        // render of E-line-multiple-picture has Calibri, which has none).
        assert_eq!(measure(vec![], 30.0, true, 1.5), (39.0, 30.0, 6.5));
        assert_eq!(measure(no_leading(), 30.0, true, 1.5), (38.25, 30.0, 5.75));
        // Closer than single, the line loses what its text loses, and the picture stands at
        // the bottom of what is left (the same document, 0.8 lines).
        assert_eq!(measure(vec![], 30.0, false, 0.5), (23.5, 23.5, 0.0));
        assert_eq!(measure(no_leading(), 30.0, true, 0.5), (26.75, 25.5, 0.0));
        assert_eq!(measure(vec![], 5.0, false, 0.5), (6.5, 6.5, 0.0));
    }

    #[test]
    fn a_picture_s_run_counts_beside_text_in_mode_15_and_no_empty_line_at_least_a_height() {
        use crate::ir::{
            DocumentSettings, ImageData, ImageFormat, InlineObject, ObjectContent, Picture, Shape,
            ShapeGeometry, Size,
        };
        // The test font's line is 11.5 pt at 10 pt, the size of the text, and 23 pt at 20 pt,
        // that of the object's run; the mark has the size of the text.
        let book = book(vec![minimal()]);
        let measure = |mode: CompatMode, text: bool, shape: bool, object: f64, line| {
            let mut document = Document::new(DocumentSettings::default().with_compat_mode(mode));
            let mut style = |size: f64| {
                document.add_run_style(
                    RunStyle::default()
                        .with_fonts(RunFonts::new("Officewright Test"))
                        .with_size(Pt(size)),
                )
            };
            let (small, big) = (style(10.0), style(20.0));
            let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
            let content = if shape {
                ObjectContent::Shape(Shape::new(ShapeGeometry::LineDown))
            } else {
                ObjectContent::Picture(Picture::new(image))
            };
            let object = InlineObject::new(content, Size::new(Pt(40.0), Pt(object)));
            let mut inlines = vec![Inline::Object(object.with_style(Some(big)))];
            inlines.extend(text.then(|| Inline::text("A", small)));
            let props = ParagraphProps::default().with_spacing(Spacing::default().with_line(line));
            let layout = lay_out(
                &document,
                &Paragraph::new(small)
                    .with_props(props)
                    .with_inlines(inlines),
                Pt(200.0),
                &mut Fonts::new(&book),
                &mut Shaper::new(),
                &Location::default(),
            );
            let line = layout.lines.first().expect("a line");
            (line.height.0, line.baseline.0, line.below_text.0)
        };
        let (old, new) = (CompatMode::Word2010, CompatMode::Word2013);
        let (single, double) = (LineSpacing::Multiple(1.0), LineSpacing::Multiple(2.0));
        // A picture of 5 pt beside the text: the line is its run's empty line, twice at 2 lines,
        // the text's descent of 2.5 pt below the baseline (family 3 of the Word sweep:
        // pictures of 8 and 20 pt in a run of 28 pt beside 11 pt text).
        assert_eq!(measure(new, true, false, 5.0, single), (23.0, 20.5, 0.0));
        assert_eq!(measure(new, true, false, 5.0, double), (46.0, 20.5, 23.0));
        // One of 30 pt makes the line itself, and the run gives the room
        // (E-line-multiple-mixed, cases 8 and 36).
        assert_eq!(measure(new, true, false, 30.0, single), (32.5, 30.0, 0.0));
        assert_eq!(measure(new, true, false, 30.0, double), (55.5, 30.0, 23.0));
        // In mode 14 the text alone gives it (cases 8 and 36 of E-line-multiple-mixed-14).
        assert_eq!(measure(old, true, false, 5.0, single), (11.5, 9.0, 0.0));
        assert_eq!(measure(old, true, false, 30.0, double), (44.0, 30.0, 11.5));
        // In lines of at least a height a picture alone stands at the bottom of the minimum, or
        // makes the line (the sweep: a picture of 8 pt with minimums of 6 and 12 pt).
        let at_least = |height: f64| LineSpacing::AtLeast(Pt(height));
        for mode in [old, new] {
            for (minimum, height) in [(3.0, 5.0), (8.0, 8.0), (30.0, 30.0)] {
                assert_eq!(
                    measure(mode, false, false, 5.0, at_least(minimum)),
                    (height, height, 0.0),
                    "{mode:?}, at least {minimum} pt"
                );
            }
            // Beside text the run counts there no more (a hypothesis).
            assert_eq!(
                measure(mode, true, false, 5.0, at_least(3.0)),
                (11.5, 9.0, 0.0)
            );
        }
        // The run of a drawn line adds nothing beside text, and its empty line counts in lines
        // of at least a height (hypotheses).
        assert_eq!(measure(new, true, true, 5.0, double), (23.0, 9.0, 11.5));
        assert_eq!(
            measure(new, false, true, 5.0, at_least(3.0)),
            (23.0, 18.0, 0.0)
        );
    }

    #[test]
    fn multiple_line_spacing_grows_raised_and_lowered_text_with_its_leading() {
        use crate::ir::{CompatFlag, DocumentSettings};
        use crate::testing::patched;
        // As above: ascent 9 pt, descent 2.5 pt, leading 1.5 pt.
        let book = book(vec![patched(minimal(), b"hhea", 8, &300i16.to_be_bytes())]);
        let measure = |flags: Vec<CompatFlag>, position: f64, factor: f64| {
            let mut document = Document::new(DocumentSettings::default().with_compat_flags(flags));
            let style = document.add_run_style(
                RunStyle::default()
                    .with_fonts(RunFonts::new("Officewright Test"))
                    .with_size(Pt(10.0))
                    .with_position(Pt(position)),
            );
            let spacing = Spacing::default().with_line(LineSpacing::Multiple(factor));
            let paragraph = Paragraph::new(style)
                .with_props(ParagraphProps::default().with_spacing(spacing))
                .with_inlines(vec![Inline::text("A", style)]);
            let mut fonts = Fonts::new(&book);
            let layout = lay_out(
                &document,
                &paragraph,
                Pt(200.0),
                &mut fonts,
                &mut Shaper::new(),
                &Location::default(),
            );
            let line = layout.lines.first().expect("a line");
            (line.height.0, line.baseline.0, line.below_text.0)
        };
        let no_leading = || vec![CompatFlag::NoLeading];
        // The room below the text is the font's line, 13 pt, or 11.5 pt without the leading,
        // however far the text is raised (a hypothesis) or lowered.
        assert_eq!(measure(vec![], 0.0, 2.0), (26.0, 10.5, 13.0));
        assert_eq!(measure(vec![], 3.0, 2.0), (26.5, 13.5, 13.0));
        assert_eq!(measure(no_leading(), 3.0, 2.0), (23.5, 12.0, 11.5));
        // Lowered by more than its ascent and leading, the text reaches from the baseline to
        // 22.5 pt below it, and its leading makes the line no taller: E-line-multiple-mixed,
        // cases 10 and 13, where Word's lines of 11 pt text lowered 14 pt are 16.4 pt tall,
        // the 14 pt and the descent, in Liberation Sans and Times New Roman alike (#820).
        assert_eq!(measure(vec![], -20.0, 1.0), (22.5, 0.0, 0.0));
        // At 2 lines Word adds the 12.65 pt of their font to them (cases 38 and 41, and those
        // of E-line-multiple-mixed-14; #922).
        assert_eq!(measure(vec![], -20.0, 2.0), (35.5, 0.0, 13.0));
        assert_eq!(measure(no_leading(), -20.0, 2.0), (34.0, 0.0, 11.5));
        // Closer than single the line is scaled whole (a hypothesis).
        assert_eq!(measure(vec![], -20.0, 0.5), (11.25, 0.0, 0.0));
        // Lowered by less than both, the part of them left above the baseline counts.
        assert_eq!(measure(vec![], -10.0, 1.0), (13.0, 0.5, 0.0));
    }

    #[test]
    fn multiple_line_spacing_adds_the_font_s_line_to_a_line_without_text() {
        use crate::ir::BreakClear;
        use crate::testing::patched;
        // As above: a line of 13 pt with ascent 9 pt, descent 2.5 pt, leading 1.5 pt. An empty
        // paragraph and the lines of a tab and of a break alone get its 13 pt at 2 lines.
        let book = book(vec![patched(minimal(), b"hhea", 8, &300i16.to_be_bytes())]);
        let mut document = Document::default();
        let style = document.add_run_style(
            RunStyle::default()
                .with_fonts(RunFonts::new("Officewright Test"))
                .with_size(Pt(10.0)),
        );
        let broken = [
            Inline::line_break(BreakClear::None, style),
            Inline::text("A", style),
        ];
        for (what, inlines) in [
            ("nothing", vec![]),
            ("a tab", vec![Inline::tab(style)]),
            ("a break", broken.to_vec()),
        ] {
            for (factor, expected) in [(1.0, (13.0, 10.5, 0.0)), (2.0, (26.0, 10.5, 13.0))] {
                let spacing = Spacing::default().with_line(LineSpacing::Multiple(factor));
                let layout = lay_out(
                    &document,
                    &Paragraph::new(style)
                        .with_props(ParagraphProps::default().with_spacing(spacing))
                        .with_inlines(inlines.clone()),
                    Pt(200.0),
                    &mut Fonts::new(&book),
                    &mut Shaper::new(),
                    &Location::default(),
                );
                let line = layout.lines.first().expect("a line");
                assert_eq!(
                    (line.height.0, line.baseline.0, line.below_text.0),
                    expected,
                    "{what}, {factor} lines"
                );
            }
        }
    }

    #[test]
    fn tabs_go_to_the_automatic_stops_and_justification_widens_spaces() {
        let tabbed = |style| {
            vec![
                Inline::text("A", style),
                Inline::tab(style),
                Inline::text("A", style),
            ]
        };
        let (layout, _) = lay(tabbed, ParagraphProps::default(), 100.0);
        let line = layout.lines.first().expect("a line");
        let starts: Vec<f64> = line.pieces.iter().map(|piece| piece.x.0).collect();
        // The tab runs from 6 pt to the stop at 36 pt.
        assert_eq!(starts, [0.0, 6.0, 36.0]);
        assert_eq!(line.width.0, 42.0);
        // Justified: the first of two lines widened to 30 pt by its one space, which
        // takes all of the 3.5 pt; the space at its end still hangs.
        let both = ParagraphProps::default().with_alignment(Alignment::Both);
        let (layout, _) = lay(text("AA AA AA"), both, 30.0);
        assert_eq!(widths(&layout), [30.0, 12.0]);
        let line = layout.lines.first().expect("a line");
        let glyphs: Vec<(f64, f64)> = line
            .pieces
            .iter()
            .flat_map(|piece| piece.glyphs(&layout.itemized))
            .map(|glyph| (glyph.x.0, glyph.advance.0))
            .collect();
        assert_eq!(
            glyphs,
            [
                (0.0, 6.0),
                (6.0, 6.0),
                (12.0, 6.0),
                (18.0, 6.0),
                (24.0, 6.0),
                (30.0, 2.5)
            ]
        );
    }
}
