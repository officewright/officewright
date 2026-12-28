//! Paragraphs and their formatting in effect as IR paragraphs.

use std::collections::HashMap;
use std::sync::Arc;

use officewright_core::Pt;
use officewright_layout::ReportKind;
use officewright_layout::ir;

use super::style::color;
use super::{Once, Translator};
use crate::model::properties::Frame;
use crate::model::{
    Border, BorderStyle, Justification, LineSpacing, Paragraph, ParagraphFormat, PositionTab,
    PositionTabAlignment, PositionTabBase, RunContent, TabKind, TabLeader,
};

/// A paragraph: its formatting, its mark, its list and its content; and whether its mark
/// is deleted or moved away as a tracked change, which the caller lists once a block
/// follows it, as Word joins the paragraph to that block.
pub(super) fn paragraph<'a>(
    t: &mut Translator<'a>,
    paragraph: Paragraph<'a>,
) -> (ir::Paragraph, bool) {
    let format = t.formats.paragraph(paragraph);
    // The IR has no right-to-left paragraphs and no frames yet, so the PDF lays these out
    // as ordinary paragraphs, left to right (#303).
    if format.right_to_left() {
        t.report_once(
            Once::RightToLeft,
            "a right-to-left paragraph (w:bidi) is laid out left to right, here and wherever else the document has one",
        );
    }
    match format.frame {
        Some(Frame::Frame) => t.report_once(
            Once::Frame,
            "a text frame (w:framePr) is laid out as an ordinary paragraph, here and wherever else the document has one",
        ),
        Some(Frame::DropCap) => t.report_once(
            Once::DropCap,
            "a drop cap (w:framePr) is laid out as an ordinary paragraph, here and wherever else the document has one",
        ),
        None => {}
    }
    let mark = t.formats.paragraph_mark(paragraph);
    let mark_size = mark.size();
    let mark = t.run_style(&mark);
    let list = format.list().and_then(|list| {
        let instance = t.list_instance(list.instance())?;
        let label = t.formats.list_label(paragraph)?;
        // The label is drawn with its run style as runs are, so what its format asks for
        // and the PDF leaves out is listed as a run's is, when it shows: it is not hidden
        // and its text draws something.
        if !label.hidden() {
            let shows = u8::try_from(list.level_number())
                .is_ok_and(|level| t.label_draws(list.instance(), level));
            t.report_run_features(&label, shows);
        }
        let label = t.run_style(&label);
        let level = u8::try_from(list.level_number()).ok()?;
        Some(ir::ListItem::new(instance, level, label))
    });
    let first_line_size = first_line_size(t, paragraph, &format, mark_size);
    let props = props(t, &format, first_line_size).with_style_key(t.style_key(paragraph));
    let props = t.shared_props(props);
    let indent = props.indent();
    let between = |width: Pt| Pt(width.0 - indent.start().0 - indent.end().0);
    let widths = (between(t.text_width), between(t.column_width));
    let outer = (t.paragraph_width, t.rule_width);
    (t.paragraph_width, t.rule_width) = widths;
    t.path.push(super::Step::Field("inlines"));
    let inlines = t.inlines(paragraph, mark);
    t.path.pop();
    (t.paragraph_width, t.rule_width) = outer;
    let paragraph = ir::Paragraph::new(mark)
        .with_props(props)
        .with_inlines(inlines)
        .with_list(list);
    (paragraph, format.mark_deleted)
}

/// How many paragraph properties are kept for one fingerprint: others with that
/// fingerprint get properties of their own, so the comparisons stay bounded.
pub(super) const SHARED_PER_FINGERPRINT: usize = 4;

impl Translator<'_> {
    /// `props`, or equal properties given to an earlier paragraph: 500,000 paragraphs of
    /// one style with 64 tab stops hold the stops once (#275).
    fn shared_props(&mut self, props: ir::ParagraphProps) -> Arc<ir::ParagraphProps> {
        let key = fingerprint(&props);
        self.paragraph_props.share(key, props)
    }
}

/// Paragraph properties given to the IR so far, by their fingerprint, at most
/// [`SHARED_PER_FINGERPRINT`] for each: a paragraph whose properties equal kept ones
/// shares them, found with at most that many comparisons. The first properties of a
/// fingerprint are kept in the map itself and only further ones in a list, so that
/// 500,000 paragraphs that all differ cost no allocation each besides the map's.
#[derive(Default)]
pub(super) struct SharedProps {
    first: HashMap<u64, Arc<ir::ParagraphProps>>,
    more: HashMap<u64, Vec<Arc<ir::ParagraphProps>>>,
}

impl SharedProps {
    /// `props`, or kept properties of the fingerprint `key` that are equal to them; only
    /// equality decides, the fingerprint only finds the candidates.
    fn share(&mut self, key: u64, props: ir::ParagraphProps) -> Arc<ir::ParagraphProps> {
        let Some(first) = self.first.get(&key) else {
            let shared = Arc::new(props);
            #[cfg(test)]
            super::work(|work| work.paragraph_props += 1);
            self.first.insert(key, Arc::clone(&shared));
            return shared;
        };
        let more = self.more.get(&key).map_or(&[][..], Vec::as_slice);
        for candidate in std::iter::once(first).chain(more) {
            #[cfg(test)]
            super::work(|work| work.props_compared += 1);
            if **candidate == props {
                return Arc::clone(candidate);
            }
        }
        #[cfg(test)]
        super::work(|work| work.paragraph_props += 1);
        let shared = Arc::new(props);
        let more = self.more.entry(key).or_default();
        if more.len() + 1 < SHARED_PER_FINGERPRINT {
            more.push(Arc::clone(&shared));
        }
        shared
    }
}

/// A hash of every field that equality of paragraph properties compares, so that only
/// properties that are equal share a fingerprint, but for a collision of the hash: four
/// paragraphs that differ only in a field left out would take every place of their
/// fingerprint and keep the paragraphs after them from sharing (review of #390).
fn fingerprint(props: &ir::ParagraphProps) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let indent = props.indent();
    let spacing = props.spacing();
    for value in [
        indent.start(),
        indent.end(),
        indent.first_line(),
        spacing.before(),
        spacing.after(),
    ] {
        value.0.to_bits().hash(&mut hasher);
    }
    props.alignment().hash(&mut hasher);
    props.style_key().hash(&mut hasher);
    props.outline_level().hash(&mut hasher);
    [
        spacing.before_auto(),
        spacing.after_auto(),
        props.contextual_spacing(),
        props.keep_next(),
        props.keep_lines(),
        props.widow_control(),
        props.page_break_before(),
        props.word_wrap(),
        props.suppress_auto_hyphens(),
    ]
    .hash(&mut hasher);
    match spacing.line() {
        ir::LineSpacing::Multiple(factor) => (0u8, factor.to_bits()).hash(&mut hasher),
        ir::LineSpacing::Exact(height) => (1u8, height.0.to_bits()).hash(&mut hasher),
        ir::LineSpacing::AtLeast(height) => (2u8, height.0.to_bits()).hash(&mut hasher),
        // A rule of a later IR: its kind alone.
        other => std::mem::discriminant(&other).hash(&mut hasher),
    }
    props.tabs().len().hash(&mut hasher);
    for tab in props.tabs() {
        (tab.position().0.to_bits(), tab.kind(), tab.leader()).hash(&mut hasher);
    }
    let borders = props.borders();
    for border in [
        borders.top(),
        borders.bottom(),
        borders.start(),
        borders.end(),
        borders.between(),
        borders.bar(),
    ] {
        border
            .map(|border| {
                (
                    border.style(),
                    border.width().0.to_bits(),
                    border.space().0.to_bits(),
                    border.color(),
                    border.shadow(),
                )
            })
            .hash(&mut hasher);
    }
    props
        .shading()
        .map(|shading| (shading.pattern(), shading.color(), shading.fill()))
        .hash(&mut hasher);
    hasher.finish()
}

/// The size of a character of the paragraph's first-line or hanging indent in character
/// units off a grid of characters: that of its first run whose text shows, neither deleted
/// or moved away nor hidden, and the mark's in a paragraph without such text. Word's render
/// of word-rules/E-paragraph-units-sizes.docx hangs by the text's 10 or 14 pt beside marks
/// of 11, 14 and 10 pt (cases 01 to 04, #761). A first-line indent is the same property with
/// the other sign ([MS-DOC] sprmPDxcLeft1), so it is taken to measure alike; the renders that
/// have one (generated/contract-zh and notice-zh) have text and mark of one size. Which run
/// counts when several sizes follow, and that a hidden one does not, no render shows (#452).
fn first_line_size<'a>(
    t: &mut Translator<'a>,
    paragraph: Paragraph<'a>,
    format: &ParagraphFormat,
    mark_size: Pt,
) -> Pt {
    if t.char_pitch.is_some()
        || format
            .first_line_indent_chars()
            .is_none_or(|chars| chars == 0)
    {
        return mark_size;
    }
    paragraph
        .kept_runs()
        .filter(|run| {
            run.content()
                .any(|content| matches!(content, RunContent::Text(text) if !text.is_empty()))
        })
        .map(|run| t.formats.run(run))
        .find(|format| !format.hidden())
        .map_or(mark_size, |format| format.size())
}

/// The paragraph's properties in the IR. Indents in character units are hundredths of a
/// character, and spacing in line units hundredths of a line: 12 pt without a document
/// grid, as Word's render of word-rules/E-paragraph-units.docx shows, and the grid's pitch
/// on one (#761). A character of a start or end indent is Normal's font size: Word's render
/// of E-paragraph-units-normal.docx shows Normal's 16 pt over defaults of 11 pt, whatever
/// the size of the paragraph's mark and text, Latin or East Asian, 11 or 20 pt (cases 01
/// to 05, #696), and that of E-paragraph-units-sizes.docx Normal's 11 pt in a paragraph
/// style of 14 pt (cases 01 and 04). A character of a first-line or hanging indent is
/// `first_line_size` ([`first_line_size`]). On a grid of characters a character is the
/// grid's, 21 pt in E-paragraph-units-char-grid.docx (#761); that render has Normal, mark and
/// text of one size, so that a hanging or first-line indent takes the grid's character there
/// too, whatever the text's size, is a hypothesis (#452).
///
/// A hanging indent in characters starts the first line at the start indent in
/// characters, and the other lines as far past it as the paragraph hangs
/// (E-paragraph-units-sizes, cases 01 to 04). On a grid of characters, a hanging indent in
/// characters beside a start indent in points starts the first line at the margin, as Word
/// drops that start indent (E-paragraph-units-char-grid, case 02); off a grid it keeps the
/// start indent, which no render shows.
fn props(
    t: &mut Translator<'_>,
    format: &ParagraphFormat,
    first_line_size: Pt,
) -> ir::ParagraphProps {
    // As far as lengths in points go (`units::measure`); hundredths come from the file.
    let bound = f64::from(i32::MAX) / 20.0;
    let char_pitch = t.char_pitch;
    // Normal's size, worked out only for a paragraph that has a start or end indent in
    // characters off a grid of characters.
    let normal_size = match char_pitch {
        Some(pitch) => pitch,
        None if format.start_indent_chars().is_some() || format.end_indent_chars().is_some() => {
            t.formats.default_mark().size()
        }
        None => Pt(0.0),
    };
    let first_line_size = char_pitch.unwrap_or(first_line_size);
    let in_chars = |chars: Option<i64>, points: Pt, size: Pt| {
        chars.map_or(points, |chars| {
            Pt((chars as f64 / 100.0 * size.0).clamp(-bound, bound))
        })
    };
    let line_unit = t.line_unit;
    let mut points_kept = false;
    let mut in_lines = |lines: Option<i64>, points: Pt| match (lines, line_unit) {
        (None, _) => points,
        (Some(lines), Some(unit)) => Pt((lines as f64 / 100.0 * unit.0).clamp(0.0, bound)),
        (Some(_), None) => {
            points_kept = true;
            points
        }
    };
    let before = in_lines(format.before_spacing_lines(), format.before_spacing());
    let after = in_lines(format.after_spacing_lines(), format.after_spacing());
    if points_kept {
        t.leave_out(ReportKind::FeatureUnsupported, || {
            "spacing in line units on a document grid keeps its value in points".into()
        });
    }
    let alignment = match format.justification() {
        Justification::Start | Justification::Left => ir::Alignment::Start,
        Justification::Center => ir::Alignment::Center,
        Justification::End | Justification::Right => ir::Alignment::End,
        Justification::Both => ir::Alignment::Both,
        Justification::Distribute => ir::Alignment::Distribute,
        other => {
            t.leave_out(ReportKind::FeatureUnsupported, || {
                format!("the alignment {} is laid out as justified", other.to_xml())
            });
            ir::Alignment::Both
        }
    };
    let start = in_chars(
        format.start_indent_chars(),
        format.start_indent(),
        normal_size,
    );
    let first_line = in_chars(
        format.first_line_indent_chars(),
        format.first_line_indent(),
        first_line_size,
    );
    // A hanging indent in characters starts the first line at the start indent in
    // characters, or at the margin on a grid of characters, and the other lines as far past
    // it as it hangs.
    let hanging = format
        .first_line_indent_chars()
        .is_some_and(|chars| chars < 0);
    let start = match (format.start_indent_chars(), hanging, char_pitch) {
        (Some(_), true, _) => Pt((start.0 - first_line.0).clamp(-bound, bound)),
        (None, true, Some(_)) => Pt((-first_line.0).clamp(-bound, bound)),
        _ => start,
    };
    let indent = ir::Indent::default()
        .with_start(start)
        .with_end(in_chars(
            format.end_indent_chars(),
            format.end_indent(),
            normal_size,
        ))
        .with_first_line(first_line);
    let line = match format.line_spacing() {
        LineSpacing::Multiple(factor) => ir::LineSpacing::Multiple(factor),
        LineSpacing::Exact(height) => ir::LineSpacing::Exact(height),
        LineSpacing::AtLeast(height) => ir::LineSpacing::AtLeast(height),
    };
    let spacing = ir::Spacing::default()
        .with_before(before)
        .with_after(after)
        .with_before_auto(format.before_auto_spacing())
        .with_after_auto(format.after_auto_spacing())
        .with_line(line);
    let tabs: Vec<ir::TabStop> = format.tabs().iter().filter_map(tab).collect();
    let written = format.borders();
    let borders = ir::ParagraphBorders::default()
        .with_top(written.top().and_then(|b| border(t, b)))
        .with_bottom(written.bottom().and_then(|b| border(t, b)))
        .with_start(written.start().and_then(|b| border(t, b)))
        .with_end(written.end().and_then(|b| border(t, b)))
        .with_between(written.between().and_then(|b| border(t, b)))
        .with_bar(written.bar().and_then(|b| border(t, b)));
    let shading = format.shading().and_then(|shading| t.shading(shading));
    ir::ParagraphProps::default()
        .with_alignment(alignment)
        .with_indent(indent)
        .with_spacing(spacing)
        .with_contextual_spacing(format.contextual_spacing())
        .with_keep_next(format.keep_next())
        .with_keep_lines(format.keep_lines())
        .with_widow_control(format.widow_control())
        .with_page_break_before(format.page_break_before())
        .with_tabs(tabs)
        .with_borders(borders)
        .with_shading(shading)
        .with_word_wrap(format.word_wrap())
        .with_suppress_auto_hyphens(format.suppress_auto_hyphens())
        .with_outline_level(format.outline_level())
}

/// A tab stop; a stop that clears one of a lower level is not in a format.
fn tab(stop: &crate::model::TabStop) -> Option<ir::TabStop> {
    let kind = match stop.kind()? {
        TabKind::Start | TabKind::Left | TabKind::Number => ir::TabKind::Start,
        TabKind::Center => ir::TabKind::Center,
        TabKind::End | TabKind::Right => ir::TabKind::End,
        TabKind::Decimal => ir::TabKind::Decimal,
        TabKind::Bar => ir::TabKind::Bar,
        TabKind::Clear => return None,
    };
    Some(
        ir::TabStop::default()
            .with_position(stop.position())
            .with_kind(kind)
            .with_leader(leader(stop.leader().unwrap_or(TabLeader::None))),
    )
}

/// What fills the space before a tab stop.
fn leader(leader: TabLeader) -> ir::TabLeader {
    match leader {
        TabLeader::None => ir::TabLeader::None,
        TabLeader::Dot => ir::TabLeader::Dot,
        TabLeader::Hyphen => ir::TabLeader::Hyphen,
        TabLeader::Underscore => ir::TabLeader::Underscore,
        TabLeader::Heavy => ir::TabLeader::Heavy,
        TabLeader::MiddleDot => ir::TabLeader::MiddleDot,
    }
}

/// An absolute position tab.
pub(super) fn position_tab(tab: PositionTab) -> ir::PositionTab {
    let alignment = match tab.alignment() {
        PositionTabAlignment::Left => ir::PositionTabAlignment::Start,
        PositionTabAlignment::Center => ir::PositionTabAlignment::Center,
        PositionTabAlignment::Right => ir::PositionTabAlignment::End,
    };
    let base = match tab.base() {
        PositionTabBase::Margin => ir::PositionTabBase::Margins,
        PositionTabBase::Indent => ir::PositionTabBase::Indents,
    };
    ir::PositionTab::default()
        .with_alignment(alignment)
        .with_base(base)
        .with_leader(leader(tab.leader()))
}

/// A border; none for a border of style `none` or `nil`.
pub(super) fn border(t: &mut Translator<'_>, border: &Border) -> Option<ir::Border> {
    use BorderStyle as B;
    use ir::BorderStyle as I;
    let style = match border.style()? {
        B::None | B::Nil => return None,
        B::Single => I::Single,
        B::Thick => I::Thick,
        B::Double => I::Double,
        B::Dotted => I::Dotted,
        B::Dashed => I::Dashed,
        B::DotDash => I::DotDash,
        B::DotDotDash => I::DotDotDash,
        B::Triple => I::Triple,
        B::ThinThickSmallGap => I::ThinThickSmallGap,
        B::ThickThinSmallGap => I::ThickThinSmallGap,
        B::ThinThickThinSmallGap => I::ThinThickThinSmallGap,
        B::ThinThickMediumGap => I::ThinThickMediumGap,
        B::ThickThinMediumGap => I::ThickThinMediumGap,
        B::ThinThickThinMediumGap => I::ThinThickThinMediumGap,
        B::ThinThickLargeGap => I::ThinThickLargeGap,
        B::ThickThinLargeGap => I::ThickThinLargeGap,
        B::ThinThickThinLargeGap => I::ThinThickThinLargeGap,
        B::Wave => I::Wave,
        B::DoubleWave => I::DoubleWave,
        B::DashSmallGap => I::DashSmallGap,
        B::DashDotStroked => I::DashDotStroked,
        B::ThreeDEmboss => I::ThreeDEmboss,
        B::ThreeDEngrave => I::ThreeDEngrave,
        B::Outset => I::Outset,
        B::Inset => I::Inset,
    };
    let document = t.document;
    Some(
        ir::Border::default()
            .with_style(style)
            .with_width(border.width().unwrap_or_default())
            .with_space(border.space().unwrap_or_default())
            .with_color(color(document.resolve_color(border.color())))
            .with_shadow(border.shadow().unwrap_or(false)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_only_equal_properties_and_compares_a_bounded_number() {
        // From the review of #390: one fingerprint for properties that differ, as a
        // collision gives; equality decides, and the comparisons stay bounded.
        let mut shared = SharedProps::default();
        let props = |before: f64| {
            ir::ParagraphProps::default()
                .with_spacing(ir::Spacing::default().with_before(officewright_core::Pt(before)))
        };
        let first = shared.share(7, props(1.0));
        let other = shared.share(7, props(2.0));
        assert!(!Arc::ptr_eq(&first, &other));
        assert_eq!(other.spacing().before(), officewright_core::Pt(2.0));
        assert!(Arc::ptr_eq(&first, &shared.share(7, props(1.0))));
        // 1,000 more that differ, under the one fingerprint: each is compared with at
        // most four kept ones.
        super::super::WORK.set(super::super::Work::default());
        for n in 0..1000 {
            let _ = shared.share(7, props(f64::from(n) + 10.0));
        }
        let compared = super::super::WORK.get().props_compared;
        assert!(compared <= 1000 * SHARED_PER_FINGERPRINT, "{compared}");
    }

    #[test]
    fn fingerprints_every_field_that_equality_compares() {
        // From the re-check of #390: properties that differ in any one field have
        // fingerprints of their own, so that four early paragraphs that differ in it do
        // not fill a fingerprint's places and stop the sharing of the rest.
        use officewright_core::{Color, Pt};
        let base = ir::ParagraphProps::default();
        let spacing = ir::Spacing::default();
        let border = ir::Border::default().with_width(Pt(0.5));
        let red = ir::ColorValue::Rgb(Color::rgb(255, 0, 0));
        let borders =
            |set: fn(ir::ParagraphBorders, Option<ir::Border>) -> ir::ParagraphBorders,
             border: ir::Border| {
                base.clone()
                    .with_borders(set(ir::ParagraphBorders::default(), Some(border)))
            };
        let tab = ir::TabStop::default().with_position(Pt(36.0));
        let shading = ir::Shading::default();
        let variants = [
            base.clone()
                .with_indent(ir::Indent::default().with_start(Pt(1.0))),
            base.clone()
                .with_indent(ir::Indent::default().with_end(Pt(1.0))),
            base.clone()
                .with_indent(ir::Indent::default().with_first_line(Pt(1.0))),
            base.clone().with_spacing(spacing.with_before(Pt(1.0))),
            base.clone().with_spacing(spacing.with_after(Pt(1.0))),
            base.clone().with_spacing(spacing.with_before_auto(true)),
            base.clone().with_spacing(spacing.with_after_auto(true)),
            base.clone()
                .with_spacing(spacing.with_line(ir::LineSpacing::Multiple(1.5))),
            base.clone()
                .with_spacing(spacing.with_line(ir::LineSpacing::Exact(Pt(12.0)))),
            base.clone()
                .with_spacing(spacing.with_line(ir::LineSpacing::AtLeast(Pt(12.0)))),
            base.clone()
                .with_spacing(spacing.with_line(ir::LineSpacing::AtLeast(Pt(13.0)))),
            base.clone()
                .with_spacing(spacing.with_line(ir::LineSpacing::Exact(Pt(13.0)))),
            base.clone().with_alignment(ir::Alignment::Center),
            base.clone().with_contextual_spacing(true),
            base.clone().with_keep_next(true),
            base.clone().with_keep_lines(true),
            base.clone().with_widow_control(false),
            base.clone().with_page_break_before(true),
            base.clone().with_word_wrap(false),
            base.clone().with_suppress_auto_hyphens(true),
            base.clone().with_outline_level(Some(0)),
            base.clone().with_style_key(ir::StyleKey::new(1)),
            base.clone().with_tabs(vec![tab]),
            base.clone().with_tabs(vec![tab.with_position(Pt(72.0))]),
            base.clone()
                .with_tabs(vec![tab.with_kind(ir::TabKind::End)]),
            base.clone()
                .with_tabs(vec![tab.with_leader(ir::TabLeader::Dot)]),
            borders(ir::ParagraphBorders::with_top, border),
            borders(ir::ParagraphBorders::with_bottom, border),
            borders(ir::ParagraphBorders::with_start, border),
            borders(ir::ParagraphBorders::with_end, border),
            borders(ir::ParagraphBorders::with_between, border),
            borders(ir::ParagraphBorders::with_bar, border),
            borders(
                ir::ParagraphBorders::with_top,
                border.with_style(ir::BorderStyle::Double),
            ),
            borders(ir::ParagraphBorders::with_top, border.with_width(Pt(1.0))),
            borders(ir::ParagraphBorders::with_top, border.with_space(Pt(1.0))),
            borders(ir::ParagraphBorders::with_top, border.with_color(red)),
            borders(ir::ParagraphBorders::with_top, border.with_shadow(true)),
            base.clone().with_shading(Some(shading)),
            base.clone()
                .with_shading(Some(shading.with_pattern(ir::ShadingPattern::Solid))),
            base.clone().with_shading(Some(shading.with_color(red))),
            base.clone().with_shading(Some(shading.with_fill(red))),
        ];
        let mut seen = std::collections::HashMap::new();
        seen.insert(fingerprint(&base), usize::MAX);
        for (n, props) in variants.iter().enumerate() {
            assert_ne!(*props, base, "variant {n} changes nothing");
            if let Some(other) = seen.insert(fingerprint(props), n) {
                panic!("variant {n} has the fingerprint of {other}");
            }
        }
    }
}
