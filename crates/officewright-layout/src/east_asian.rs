//! Fonts for East Asian text: which they are, and the higher lines Word gives them.

// reason: the layout itself uses this once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module do.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use officewright_font::FontFace;

/// The code pages of Japanese, Simplified Chinese, Korean (Wansung), Traditional Chinese and
/// Korean (Johab) in [`FontFace::code_pages`].
const CODE_PAGES: u64 = 0b1_1111 << 17;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{face, minimal, with_code_pages};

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
}
