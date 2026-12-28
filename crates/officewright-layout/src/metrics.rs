//! The vertical metrics of a face at a size: how far its lines reach above and below the
//! baseline, which sets the height of a line of text.

// reason: the layout itself uses this once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module do.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use officewright_core::Pt;
use officewright_font::{FontFace, OutlineFormat};

use crate::east_asian::{is_east_asian, raise};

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
    /// and descent of `face` do; `None` then for a face that cannot be read or has no height of
    /// its own.
    pub(crate) fn new(face: Option<&FontFace>, height: u16, baseline: Option<u16>) -> Option<Self> {
        let Some(baseline) = baseline else {
            let own = line_metrics(face?, Pt(1.0), TypoRule::default());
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
///
/// A font for East Asian text ([`is_east_asian`]) has a higher line ([`raise`]), without
/// external leading: Word's PDFs give SimSun one, which its lines of 1.297 em do not have on
/// top. Its Windows metrics count, not the `hhea` ones: only 1.3 times the former gives the
/// lines of Yu Gothic Light, 1.673 em apart in the Word sweep. That they count even if the
/// font sets `USE_TYPO_METRICS` is a hypothesis.
pub(crate) fn line_metrics(face: &FontFace, size: Pt, rule: TypoRule) -> LineMetrics {
    let metrics = face.metrics();
    let scale = size.0 / f64::from(face.units_per_em().max(1));
    let scaled = |units: f64| Pt(units * scale);
    let hhea = metrics.hhea();
    let east_asian = is_east_asian(face);
    let typo_rule = match rule {
        TypoRule::Always => true,
        TypoRule::Never => false,
        TypoRule::TrueTypeOnly => {
            !east_asian && face.outline_format() == Some(OutlineFormat::TrueType)
        }
    };
    if let (Some(typo), true) = (metrics.typo(), typo_rule && metrics.use_typo_metrics()) {
        return LineMetrics {
            ascent: scaled(f64::from(typo.ascender())),
            descent: scaled(-f64::from(typo.descender())),
            leading: scaled(f64::from(typo.line_gap()).max(0.0)),
        };
    }
    match metrics.win() {
        // A face with code pages has an `OS/2` table, and so Windows metrics.
        Some(win) if east_asian => {
            let (ascent, descent) = (f64::from(win.ascent()), f64::from(win.descent()));
            let raise = raise(ascent + descent);
            LineMetrics {
                ascent: scaled(ascent + raise),
                descent: scaled(descent + raise),
                leading: Pt(0.0),
            }
        }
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
    use crate::testing::{face, minimal, patched, with_code_pages, with_typo_metrics};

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
        let measured = StandInLine::new(Some(&face), 11_250, Some(10_000));
        let stand_in = own.standing_in(measured, Pt(8.0));
        assert_eq!((stand_in.ascent, stand_in.descent), (Pt(8.0), Pt(1.0)));
        let height = stand_in.height();
        assert_eq!((stand_in.leading, height), (Pt(0.0), Pt(9.0)));
        // The test font's own parts the line at 0.9 of its 1.15 em.
        let parted = StandInLine::new(Some(&face), 11_250, None);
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
    fn a_font_for_east_asian_text_has_a_higher_line() {
        // Windows ascent 900 and descent 250: 0.15 of 1150 is 172.5, 173 whole units, above
        // the ascent and as many below the descent.
        let japanese = |font| with_code_pages(font, 0x0002_009F);
        assert_eq!(
            at_10(japanese(minimal()), TypoRule::default()),
            (10.73, 4.23, 0.0)
        );
        // An hhea line taller than the Windows one adds no leading, and the font keeps its
        // Windows metrics when it sets USE_TYPO_METRICS.
        let tall = patched(minimal(), b"hhea", 8, &300i16.to_be_bytes());
        for font in [tall, with_typo_metrics(minimal())] {
            assert_eq!(
                at_10(japanese(font), TypoRule::default()),
                (10.73, 4.23, 0.0)
            );
        }
        // Where the rule honours the flag in every font, the typographic metrics, as they are.
        let flagged = japanese(with_typo_metrics(minimal()));
        assert_eq!(at_10(flagged, TypoRule::Always), (8.0, 2.0, 0.9));
        // A font of 256 units to the em and as high: lines of 332 units, 1.297 em, as Word sets
        // those of SimSun and MS Gothic.
        let font = [(b"head", 18, 256u16), (b"OS/2", 74, 200), (b"OS/2", 76, 56)]
            .into_iter()
            .fold(japanese(minimal()), |font, (tag, offset, value)| {
                patched(font, tag, offset, &value.to_be_bytes())
            });
        let metrics = line_metrics(&face(font), Pt(256.0), TypoRule::default());
        assert_eq!((metrics.ascent, metrics.descent), (Pt(238.0), Pt(94.0)));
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
