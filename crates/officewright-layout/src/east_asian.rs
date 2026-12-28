//! Fonts for East Asian text: which they are, the higher lines Word gives them, and the room
//! their text keeps where the layout lacks the font.

// reason: the layout itself uses this once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module do.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use officewright_core::Pt;
use officewright_font::{FontFace, GlyphId};

use crate::metrics::LineMetrics;
use crate::slot::{east_asian, shared_with_east_asian};

/// The code pages of Japanese, Simplified Chinese, Korean (Wansung), Traditional Chinese and
/// Korean (Johab) in [`FontFace::code_pages`].
const CODE_PAGES: u64 = 0b1_1111 << 17;

/// The horizontal scales the PDF writer takes.
const H_SCALE: (f64, f64) = (0.01, 10.0);

/// Whether `face` is a font for East Asian text: it says it supports a Japanese, Chinese or
/// Korean code page.
///
/// Of the 36 fonts whose lines the Word sweep measures (family 2), Word raises those of the
/// six with such a bit in the signature its font table gives them (MS Gothic, Yu Gothic
/// Light, SimSun, DengXian, Microsoft JhengHei, Malgun Gothic) and of no other: what a line of
/// the others has beside the font's ascent and descent stands all above or all below them, as
/// leading does. That Word decides by these bits is a hypothesis: the six also have an East
/// Asian `w:charset`.
pub(crate) fn is_east_asian(face: &FontFace) -> bool {
    face.code_pages().is_some_and(|bits| bits & CODE_PAGES != 0)
}

/// How far Word raises a line of an East Asian font above the font's ascent, and as far again
/// below its descent, in font design units: 0.15 of the `height` of the two together, in whole
/// units.
///
/// The Word sweep (family 2, single spacing at 8 to 36 pt, mode 15) shows it. The lines of
/// SimSun and MS Gothic stand 1.2967 to 1.2972 em apart, with 1.0044 to 1.0082 em above the
/// baseline: not 1.3 em and 1.009, but what whole units of 1/256 em leave, 332 and 258 of them.
/// Those of DengXian stand 1.354 em apart and those of Yu Gothic Light 1.673, as this gives
/// them. Those of Malgun Gothic and Microsoft JhengHei, 1.730, tell that each half is rounded
/// to the nearest unit: 409 units of the 408.6. The room is the font's, not the text's: the
/// sweep's lines hold Latin letters. The corpus agrees:
///
/// - SimSun: `contract-zh` (12 pt, mode 15), 15.6 pt, and 23.35 pt on average over 22 lines at
///   1.5 line spacing, which so multiplies the raised line; `E-solidus-break` and
///   `E-solidus-break-14` (11 pt, modes 15 and 14), 14.28 pt;
/// - Microsoft YaHei: `quote-zh` (10.5 pt, mode 15), 18.0 pt;
/// - MS Gothic: `form-ec-state-aid-notification-de`, `-el` and `-bg` (12 pt, mode 14), 15.5 to
///   15.6 pt;
/// - exact line spacing knows no such room: FangSong in `notice-zh`, 28 pt.
///
/// None of these documents has a document grid. That documents of modes 11 and 12, of
/// which the corpus has none in such a font, are laid out alike is a hypothesis.
pub(crate) fn raise(height: f64) -> f64 {
    (height * 0.15).round()
}

/// How text of an East Asian font that the layout lacks is drawn.
///
/// Word has such a font, the one the document names or one of its own for a character that
/// font lacks. The text keeps the room it has there, so that the lines and pages after it do
/// not move: the line of an East Asian font in every case, its own where that was measured
/// ([`Choice::in_cell`](crate::fonts::Choice::in_cell)) and else one measured for two and taken
/// for all others ([`line`](Self::line)), and the width of its cell where only the
/// missing-glyph shape stands for the character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cell {
    /// As wide as it is in the font that draws it.
    Drawn,
    /// As the missing-glyph shape, across a full cell, 1 em: the width of ☐ in MS Gothic
    /// (`form-ec-state-aid-notification-de`) and of Chinese text in SimSun (`contract-zh`).
    /// That the other characters East Asian fonts share with others are as wide is a
    /// hypothesis.
    Full,
    /// As the missing-glyph shape, across half a cell: a halfwidth form.
    Half,
}

impl Cell {
    /// What the report says of text on lines of [`line`](Self::line) in the entry of the
    /// substitution of its font.
    pub(crate) const LINE_REPORTED: &'static str =
        "on lines as high as those of \"SimSun\" and \"MS Gothic\", with the same baseline";

    /// The cell of `ch`, whose font lacks it or is not there: of all text of an East Asian
    /// font that is not installed (`missing`), and of East Asian text in any font, since only
    /// an East Asian font has it. `drawn` says whether some font draws the character. One
    /// that none draws takes the width of a cell if it is East Asian or one that East Asian
    /// fonts share with others, such as ☐, and that of the shape otherwise.
    pub(crate) fn of(ch: char, missing: bool, drawn: bool) -> Option<Self> {
        let wide = east_asian(ch) || missing && shared_with_east_asian(ch);
        match ch {
            _ if !(missing || wide) => None,
            _ if drawn || !wide => Some(Self::Drawn),
            // Halfwidth punctuation, katakana and Hangul; halfwidth symbols.
            '\u{FF61}'..='\u{FFDC}' | '\u{FFE8}'..='\u{FFEE}' => Some(Self::Half),
            _ => Some(Self::Full),
        }
    }

    /// The line of the cell for text at `size`: that of SimSun and MS Gothic, whose ascent and
    /// descent make 1 em ([`raise`]), 258 of 256 units above the baseline and 74 below.
    ///
    /// Those two were measured. That SimHei, FangSong, KaiTi and every other missing font
    /// without a line height of its own
    /// ([`Resolution::line_height`](officewright_font::Resolution::line_height)) has the same
    /// line is a hypothesis: how high the lines of a font are, the layout cannot know without
    /// it, and those of the fonts that have one are higher, 1.35 to 1.73 em. For a font that
    /// Word lacks too, the font it takes, and so the line, goes by the design the font table
    /// gives, which this does not follow: in Word's render of `E-missing-fonts` the word boxes
    /// of Chinese text are 1.32 em high where `w:family` is auto, modern or swiss (cases 79 to
    /// 81), and 1 em, as in SimSun, where it is roman (case 82). The entry of the font's
    /// substitution in the report says that its text, or its East Asian text, is on the lines
    /// of the two ([`LINE_REPORTED`](Self::LINE_REPORTED)).
    pub(crate) fn line(size: Pt) -> LineMetrics {
        LineMetrics {
            ascent: Pt(size.0 * 258.0 / 256.0),
            descent: Pt(size.0 * 74.0 / 256.0),
            leading: Pt(0.0),
        }
    }
}

/// The horizontal scale of text with the character scale `scale` (`w:w`, 1 for none) in
/// `cell`, drawn in `face`: the missing-glyph shape is stretched to the width of its cell, so
/// that the PDF's text has no gap after each character, which would read as a space.
pub(crate) fn h_scale(scale: f64, cell: Option<Cell>, face: &FontFace) -> f64 {
    let width = match cell {
        None | Some(Cell::Drawn) => return scale,
        Some(Cell::Full) => 1.0,
        Some(Cell::Half) => 0.5,
    };
    let em = f64::from(face.units_per_em());
    match face.advance_width(GlyphId::NOTDEF) {
        Some(advance) if advance > 0 => {
            (scale * width * em / f64::from(advance)).clamp(H_SCALE.0, H_SCALE.1)
        }
        // A shape of no width takes no room however it is stretched.
        _ => scale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{face, minimal, patched, with_code_pages};

    #[test]
    fn a_font_is_east_asian_by_its_code_pages() {
        assert!(!is_east_asian(&face(minimal())));
        // Japanese, Simplified Chinese, Korean, Traditional Chinese, Korean (Johab).
        for bit in 17..=21 {
            let font = face(with_code_pages(minimal(), 1 | 1 << bit));
            assert!(is_east_asian(&font), "bit {bit}");
        }
        // Vietnamese and Thai, the code pages beside them; OEM and symbol character sets.
        for bit in [8, 16, 22, 30, 31] {
            let font = face(with_code_pages(minimal(), 1 | 1 << bit));
            assert!(!is_east_asian(&font), "bit {bit}");
        }
    }

    #[test]
    fn the_room_above_and_below_is_in_whole_units() {
        // SimSun and MS Gothic: 332 of 256 units in all.
        assert_eq!(raise(256.0), 38.0);
        assert_eq!(raise(1000.0), 150.0);
        // 408.6 units: the height of Malgun Gothic and Microsoft JhengHei.
        assert_eq!(raise(2724.0), 409.0);
        assert_eq!(raise(0.0), 0.0);
    }

    #[test]
    fn text_has_a_cell_if_it_is_east_asian_or_its_east_asian_font_is_missing() {
        // Ideographs of the basic plane and of plane 2, kana, Hangul, fullwidth forms.
        for ch in ['中', '𠀀', 'か', '한', '（', 'Ａ'] {
            for missing in [false, true] {
                assert_eq!(Cell::of(ch, missing, false), Some(Cell::Full), "{ch}");
                assert_eq!(Cell::of(ch, missing, true), Some(Cell::Drawn), "{ch}");
            }
        }
        // Halfwidth katakana, Hangul and symbols, and the fullwidth forms beside them.
        for ch in ['\u{FF61}', 'ｱ', '\u{FFDC}', '\u{FFE8}', '\u{FFEE}'] {
            assert_eq!(Cell::of(ch, true, false), Some(Cell::Half), "{ch}");
        }
        for ch in ['\u{FF60}', '\u{FFE6}'] {
            assert_eq!(Cell::of(ch, true, false), Some(Cell::Full), "{ch}");
        }
        // Characters that other fonts have too.
        for ch in ['☐', '①', '→'] {
            assert_eq!(Cell::of(ch, true, false), Some(Cell::Full), "{ch}");
            assert_eq!(Cell::of(ch, true, true), Some(Cell::Drawn), "{ch}");
            assert_eq!(Cell::of(ch, false, false), None, "{ch}");
        }
        // Letters, Hebrew, and an emoji, which is above U+FFFF but no ideograph: in a missing
        // East Asian font they keep its line, whatever draws them.
        for ch in ['A', 'é', 'א', '\u{1F600}'] {
            for drawn in [false, true] {
                assert_eq!(Cell::of(ch, true, drawn), Some(Cell::Drawn), "{ch}");
                assert_eq!(Cell::of(ch, false, drawn), None, "{ch}");
            }
        }
    }

    #[test]
    fn the_line_of_a_cell_is_that_of_a_font_as_high_as_its_em() {
        let line = Cell::line(Pt(256.0));
        let raised = raise(256.0);
        assert_eq!(line.height(), Pt(256.0 + 2.0 * raised));
        assert_eq!((line.ascent, line.descent), (Pt(258.0), Pt(74.0)));
    }

    #[test]
    fn the_missing_glyph_shape_is_stretched_to_its_cell_within_what_the_pdf_takes() {
        // The missing-glyph shape of the test font is 500 of 1000 units wide.
        let font = face(minimal());
        assert_eq!(font.advance_width(GlyphId::NOTDEF), Some(500));
        assert_eq!(h_scale(1.0, Some(Cell::Full), &font), 2.0);
        assert_eq!(h_scale(1.0, Some(Cell::Half), &font), 1.0);
        // The character scale multiplies it.
        assert_eq!(h_scale(0.5, Some(Cell::Full), &font), 1.0);
        for cell in [None, Some(Cell::Drawn)] {
            assert_eq!(h_scale(0.5, cell, &font), 0.5, "{cell:?}");
        }
        // `w:w` goes from 1 % to 600 %, the scale of a PDF run from 1 % to 1000 %.
        assert_eq!(h_scale(6.0, Some(Cell::Full), &font), 10.0);
        let with_width = |units: u16| face(patched(minimal(), b"hmtx", 0, &units.to_be_bytes()));
        assert_eq!(h_scale(0.01, Some(Cell::Half), &with_width(1000)), 0.01);
        assert_eq!(h_scale(1.0, Some(Cell::Full), &with_width(1)), 10.0);
        // A shape without a width stays as it is.
        assert_eq!(h_scale(1.0, Some(Cell::Full), &with_width(0)), 1.0);
    }
}
