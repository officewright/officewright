//! The vertical metrics of a face at a size: how far its lines reach above and below the
//! baseline, which sets the height of a line of text.

// reason: the layout itself uses this once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module do.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use officewright_core::Pt;
use officewright_font::{FontFace, OutlineFormat};

/// When the typographic metrics of the `OS/2` table take the place of its Windows ones:
/// when the font sets `USE_TYPO_METRICS` (bit 7 of `fsSelection`), and the rule says so.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum TypoRule {
    /// For fonts with TrueType outlines only. Word's line heights in
    /// `tests/corpus/word-rules/E-line-fonts.docx` show it: Aptos and Cascadia Mono
    /// (TrueType, flag set) keep their typographic line height (13.429 pt and 12.776 pt at
    /// 11 pt), Noto Sans (CFF, flag set) its Windows one (16.707 pt, not 14.98). Whether
    /// the outline format or something else of those fonts decides is open until a Word
    /// run with a TrueType build of Noto Sans.
    #[default]
    TrueTypeOnly,
    /// For every font that sets the flag, as the OpenType specification asks.
    Always,
    /// Never: the Windows metrics, as GDI used them.
    Never,
}

/// How far a face's lines reach, in points at a font size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LineMetrics {
    /// Above the baseline.
    pub(crate) ascent: Pt,
    /// Below the baseline, as a positive distance.
    pub(crate) descent: Pt,
    /// The space a line adds below the descent; Windows' external leading.
    pub(crate) leading: Pt,
}

/// How high the lines of a font are that another font stands in for, and how the baseline
/// parts them, in shares of the font size. Every face that draws text of the font takes it,
/// so that a line that mixes them is as high as one in a single face.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StandInLine {
    /// Above the baseline.
    ascent: f64,
    /// Below the baseline, as a positive distance.
    descent: f64,
}

impl StandInLine {
    /// Lines `height` ten-thousandths of the font size high, whose baseline is `baseline`
    /// ten-thousandths below their top, or where that is not known, parts them as the ascent
    /// and descent of `face` do; `None` then for a face that has no height of its own.
    pub(crate) fn new(face: &FontFace, height: u16, baseline: Option<u16>) -> Option<Self> {
        let Some(baseline) = baseline else {
            let own = line_metrics(face, Pt(1.0), TypoRule::default());
            return Self::parted(own, height);
        };
        Some(Self {
            ascent: f64::from(baseline) / 10_000.0,
            descent: (f64::from(height) - f64::from(baseline)) / 10_000.0,
        })
    }

    fn parted(own: LineMetrics, height: u16) -> Option<Self> {
        let sum = own.ascent.0 + own.descent.0;
        let scale = f64::from(height) / 10_000.0 / sum;
        (sum > 0.0).then_some(Self {
            ascent: own.ascent.0 * scale,
            descent: own.descent.0 * scale,
        })
    }
}

impl LineMetrics {
    /// The height of a single-spaced line.
    pub(crate) fn height(self) -> Pt {
        Pt(self.ascent.0 + self.descent.0 + self.leading.0)
    }

    /// The metrics at `size` of a face that stands in for a font whose lines are as
    /// `line_height` says, if that is known: a line of that height without leading.
    pub(crate) fn standing_in(self, line_height: Option<StandInLine>, size: Pt) -> Self {
        line_height.map_or(self, |line| Self {
            ascent: Pt(line.ascent * size.0),
            descent: Pt(line.descent * size.0),
            leading: Pt(0.0),
        })
    }
}

/// The line metrics of `face` at `size`, as Word takes them: from the `OS/2` table's
/// `usWinAscent` and `usWinDescent`, with the external leading GDI adds when the
/// `hhea` line is taller ("Recommendations for OpenType fonts", baseline to baseline
/// distances); or from the typographic metrics when `rule` honours `USE_TYPO_METRICS`.
/// A face without an `OS/2` table has the `hhea` metrics. Values are not rounded.
pub(crate) fn line_metrics(face: &FontFace, size: Pt, rule: TypoRule) -> LineMetrics {
    let metrics = face.metrics();
    let scale = size.0 / f64::from(face.units_per_em().max(1));
    let scaled = |units: f64| Pt(units * scale);
    let hhea = metrics.hhea();
    let typo_rule = match rule {
        TypoRule::Always => true,
        TypoRule::Never => false,
        TypoRule::TrueTypeOnly => face.outline_format() == Some(OutlineFormat::TrueType),
    };
    if let (Some(typo), true) = (metrics.typo(), typo_rule && metrics.use_typo_metrics()) {
        return LineMetrics {
            ascent: scaled(f64::from(typo.ascender())),
            descent: scaled(-f64::from(typo.descender())),
            leading: scaled(f64::from(typo.line_gap()).max(0.0)),
        };
    }
    match metrics.win() {
        Some(win) => {
            let (ascent, descent) = (f64::from(win.ascent()), f64::from(win.descent()));
            let hhea_line = f64::from(hhea.ascender()) - f64::from(hhea.descender())
                + f64::from(hhea.line_gap());
            LineMetrics {
                ascent: scaled(ascent),
                descent: scaled(descent),
                leading: scaled((hhea_line - (ascent + descent)).max(0.0)),
            }
        }
        None => LineMetrics {
            ascent: scaled(f64::from(hhea.ascender())),
            descent: scaled(-f64::from(hhea.descender())),
            leading: scaled(f64::from(hhea.line_gap()).max(0.0)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{face, minimal, patched, with_typo_metrics};

    fn at_10(font: Vec<u8>, rule: TypoRule) -> (f64, f64, f64) {
        let metrics = line_metrics(&face(font), Pt(10.0), rule);
        let round = |pt: Pt| (pt.0 * 1e6).round() / 1e6;
        (
            round(metrics.ascent),
            round(metrics.descent),
            round(metrics.leading),
        )
    }

    #[test]
    fn a_stand_in_takes_the_line_height_of_the_font_it_replaces() {
        let own = LineMetrics {
            ascent: Pt(0.75),
            descent: Pt(0.25),
            leading: Pt(0.125),
        };
        assert_eq!(own.standing_in(None, Pt(10.0)), own);
        let line = StandInLine::parted(own, 20_000);
        assert!(line.is_some());
        // Any face that draws text of the font takes the same line.
        let other = LineMetrics {
            ascent: Pt(10.0),
            ..own
        };
        for face in [own, other] {
            let stand_in = face.standing_in(line, Pt(10.0));
            assert_eq!((stand_in.ascent, stand_in.descent), (Pt(15.0), Pt(5.0)));
            assert_eq!((stand_in.leading, stand_in.height()), (Pt(0.0), Pt(20.0)));
        }
        // A baseline that is known is where the lines have it, whatever the face.
        let face = crate::testing::face(crate::testing::minimal());
        let measured = StandInLine::new(&face, 11_250, Some(10_000));
        let stand_in = own.standing_in(measured, Pt(8.0));
        assert_eq!((stand_in.ascent, stand_in.descent), (Pt(8.0), Pt(1.0)));
        let height = stand_in.height();
        assert_eq!((stand_in.leading, height), (Pt(0.0), Pt(9.0)));
        // The test font's own parts the line at 0.9 of its 1.15 em.
        let parted = StandInLine::new(&face, 11_250, None);
        let stand_in = own.standing_in(parted, Pt(8.0));
        assert!((stand_in.ascent.0 - 9.0 * 0.9 / 1.15).abs() < 1e-9);
        assert!((stand_in.height().0 - 9.0).abs() < 1e-9);
        // A face with no height of its own has no baseline to part a line at.
        let none = LineMetrics {
            ascent: Pt(0.0),
            descent: Pt(0.0),
            leading: Pt(0.0),
        };
        assert_eq!(StandInLine::parted(none, 20_000), None);
    }

    #[test]
    fn takes_the_windows_metrics_and_the_external_leading() {
        // usWinAscent 900 and usWinDescent 250 of 1000 units at 10 pt; the hhea line,
        // 800 + 200 + 90, is shorter, so no external leading.
        for rule in [TypoRule::TrueTypeOnly, TypoRule::Always, TypoRule::Never] {
            assert_eq!(at_10(minimal(), rule), (9.0, 2.5, 0.0), "{rule:?}");
        }
        // An hhea line gap of 300 makes the hhea line 1300 units, 150 more than the
        // Windows one: external leading.
        let tall = patched(minimal(), b"hhea", 8, &300i16.to_be_bytes());
        assert_eq!(at_10(tall, TypoRule::default()), (9.0, 2.5, 1.5));
        // The size scales everything.
        let metrics = line_metrics(&face(minimal()), Pt(22.0), TypoRule::default());
        assert!((metrics.height().0 - 25.3).abs() < 1e-9, "{metrics:?}");
    }

    #[test]
    fn honours_use_typo_metrics_by_the_rule() {
        let font = with_typo_metrics(minimal());
        // A TrueType font: the typographic metrics, line gap included.
        assert_eq!(at_10(font.clone(), TypoRule::TrueTypeOnly), (8.0, 2.0, 0.9));
        assert_eq!(at_10(font.clone(), TypoRule::Always), (8.0, 2.0, 0.9));
        assert_eq!(at_10(font, TypoRule::Never), (9.0, 2.5, 0.0));
    }

    #[test]
    fn a_line_is_as_high_as_its_three_parts() {
        let metrics = LineMetrics {
            ascent: Pt(9.0),
            descent: Pt(2.5),
            leading: Pt(0.75),
        };
        assert_eq!(metrics.height(), Pt(12.25));
    }
}
