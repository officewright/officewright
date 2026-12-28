//! The lines a border is drawn as: how many, how wide and how far apart, for the borders of
//! tables and of paragraphs alike.

use officewright_core::Pt;

use crate::display::BorderDashes;
use crate::ir::{Border, BorderStyle};

/// How wide the thin lines and the gaps of a border with small gaps are, in points, whatever
/// the width of the border. Word's render of `E-table-border-strokes` shows it for borders of
/// 0.5 and 1.5 pt; that narrower and wider ones have the same is a hypothesis until a Word
/// render.
const SMALL_GAP: f64 = 0.75;

/// One line of a border.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stroke {
    /// How far its first edge is from the first edge of the border.
    pub(crate) at: f64,
    /// How wide it is.
    pub(crate) width: f64,
}

/// The lines of a border in order from its first edge, the upper or the left one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Strokes {
    /// The first line, or the only one.
    pub(crate) first: Stroke,
    /// The one between two others, in the middle of the border.
    pub(crate) middle: Option<Stroke>,
    /// The last line of a border of several.
    pub(crate) last: Option<Stroke>,
}

impl Strokes {
    /// How far the border reaches across: its lines and the gaps between them.
    pub(crate) fn room(&self) -> f64 {
        let last = self.last.unwrap_or(self.first);
        last.at + last.width
    }

    /// Whether the border has several lines.
    pub(crate) fn several(&self) -> bool {
        self.last.is_some()
    }
}

/// The lines `border` is drawn as, each width and each gap as `measure` lays it out. Word's
/// render of `E-table-border-strokes` shows those of the borders of several lines, in the same
/// order on every side of a table: the line as wide as the border comes first in
/// `thinThickSmallGap` and last in `thickThinSmallGap`, at the right and at the bottom too. A
/// border of any other style is one line as wide as the border.
pub(crate) fn strokes(border: &Border, measure: impl Fn(f64) -> f64) -> Strokes {
    let line = measure(border.width().0);
    let thin = measure(SMALL_GAP);
    // The first line, then the middle and the last one, each after the gap before it.
    let (first, middle, last) = match border.style() {
        BorderStyle::Double => (line, None, Some((line, line))),
        BorderStyle::Triple => (line, Some((line, line)), Some((line, line))),
        BorderStyle::ThinThickSmallGap => (line, None, Some((thin, thin))),
        BorderStyle::ThickThinSmallGap => (thin, None, Some((thin, line))),
        BorderStyle::ThinThickThinSmallGap => (thin, Some((thin, line)), Some((thin, thin))),
        _ => (line, None, None),
    };
    let mut end = 0.0;
    let mut next = |(gap, width): (f64, f64)| {
        let at = end + gap;
        end = at + width;
        Stroke { at, width }
    };
    Strokes {
        first: next((0.0, first)),
        middle: middle.map(&mut next),
        last: last.map(&mut next),
    }
}

/// The dots or dashes Word draws a border of `style` with, one line `width` wide as Word lays it
/// out, where a Word render shows them. They start at the left end of a border across, and,
/// a hypothesis, at the top of one down the page.
///
/// - Dots and the gaps between them are as wide as the border: 0.48 pt at 0.5 pt
///   (`E-cut-lines-text`, a paragraph's border) and 0.96 pt at 1 pt
///   (`E-table-style-header-rows-format` case 01, a table's). That they are at other widths is
///   a hypothesis.
/// - Dashes are 1.44 pt long and 0.48 apart, and those of `dashSmallGap` 2 pt and 0.4 apart, the
///   first one 0.8 pt shorter, at 0.5 pt (`E-cut-lines-text`). No render shows them at other
///   widths: such a border is drawn as a dashed line in shares of its width (#1009).
pub(crate) fn dashes(style: BorderStyle, width: f64) -> Option<BorderDashes> {
    let half_a_point = (width - 0.48).abs() < 1e-6;
    let (dash, gap, phase) = match style {
        BorderStyle::Dotted => (width, width, 0.0),
        BorderStyle::Dashed if half_a_point => (1.44, 0.48, 0.0),
        BorderStyle::DashSmallGap if half_a_point => (2.0, 0.4, 0.8),
        _ => return None,
    };
    Some(BorderDashes {
        dash: Pt(dash),
        gap: Pt(gap),
        phase: Pt(phase),
    })
}

/// Whether Word draws a border of `style` as several lines, a wave, stroked dashes or a relief
/// that [`strokes`] does not know.
pub(crate) fn simplified(style: BorderStyle) -> bool {
    matches!(
        style,
        BorderStyle::ThinThickMediumGap
            | BorderStyle::ThickThinMediumGap
            | BorderStyle::ThinThickThinMediumGap
            | BorderStyle::ThinThickLargeGap
            | BorderStyle::ThickThinLargeGap
            | BorderStyle::ThinThickThinLargeGap
            | BorderStyle::Wave
            | BorderStyle::DoubleWave
            | BorderStyle::DashDotStroked
            | BorderStyle::ThreeDEmboss
            | BorderStyle::ThreeDEngrave
            | BorderStyle::Outset
            | BorderStyle::Inset
    )
}

#[cfg(test)]
mod tests {
    use officewright_core::Pt;

    use super::*;
    use crate::paragraph::border_measure;

    /// Where each line of a border starts and how wide it is.
    type Lines = &'static [(f64, f64)];

    #[test]
    fn a_border_s_lines_are_those_word_draws_on_its_grid() {
        // Word's PDF of `E-table-border-strokes`, each line from the border's first edge, at
        // 0.5 and at 1.5 pt: the same on all six borders of a table.
        let cases: [(BorderStyle, f64, Lines); 11] = [
            (BorderStyle::Double, 0.5, &[(0.0, 0.48), (0.96, 0.48)]),
            (BorderStyle::Double, 1.5, &[(0.0, 1.44), (2.88, 1.44)]),
            (
                BorderStyle::Triple,
                0.5,
                &[(0.0, 0.48), (0.96, 0.48), (1.92, 0.48)],
            ),
            (
                BorderStyle::Triple,
                1.5,
                &[(0.0, 1.44), (2.88, 1.44), (5.76, 1.44)],
            ),
            (
                BorderStyle::ThinThickSmallGap,
                0.5,
                &[(0.0, 0.48), (1.2, 0.72)],
            ),
            (
                BorderStyle::ThinThickSmallGap,
                1.5,
                &[(0.0, 1.44), (2.16, 0.72)],
            ),
            (
                BorderStyle::ThickThinSmallGap,
                0.5,
                &[(0.0, 0.72), (1.44, 0.48)],
            ),
            (
                BorderStyle::ThickThinSmallGap,
                1.5,
                &[(0.0, 0.72), (1.44, 1.44)],
            ),
            (
                BorderStyle::ThinThickThinSmallGap,
                0.5,
                &[(0.0, 0.72), (1.44, 0.48), (2.64, 0.72)],
            ),
            (
                BorderStyle::ThinThickThinSmallGap,
                1.5,
                &[(0.0, 0.72), (1.44, 1.44), (3.6, 0.72)],
            ),
            (BorderStyle::Single, 1.5, &[(0.0, 1.44)]),
        ];
        for (style, width, expected) in cases {
            let border = Border::default().with_style(style).with_width(Pt(width));
            let lines = strokes(&border, border_measure);
            let drawn: Vec<(f64, f64)> = [Some(lines.first), lines.middle, lines.last]
                .into_iter()
                .flatten()
                .map(|line| (line.at, line.width))
                .collect();
            let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
            assert!(
                drawn.len() == expected.len()
                    && drawn
                        .iter()
                        .zip(expected)
                        .all(|(a, b)| close(a.0, b.0) && close(a.1, b.1)),
                "{style:?} {width}: {drawn:?}"
            );
            let (at, last) = expected[expected.len() - 1];
            assert!(close(lines.room(), at + last), "{style:?} {width}");
            assert_eq!(lines.several(), expected.len() > 1, "{style:?}");
        }
    }

    #[test]
    fn the_line_between_two_others_is_in_the_middle_of_the_border() {
        // Tables draw it there, whatever the widths.
        for style in [BorderStyle::Triple, BorderStyle::ThinThickThinSmallGap] {
            for width in [0.25, 0.5, 1.5, 6.0] {
                let border = Border::default().with_style(style).with_width(Pt(width));
                let lines = strokes(&border, |points| points);
                let middle = lines.middle.expect("a line between the others");
                assert_eq!(middle.at + middle.width / 2.0, lines.room() / 2.0);
                assert_eq!(middle.width, width);
            }
        }
    }
}
