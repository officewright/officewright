//! Word's device grid: the 600 dots per inch of the printer it exports its PDFs through, on
//! which it puts the sizes of the text and the pages it writes (#500).

use officewright_core::Pt;

/// The dots in an inch of Word's printer, Microsoft Print to PDF.
const DOTS_PER_INCH: f64 = 600.0;

/// A font size or a page size on whole dots, the nearest, a tie up. Word writes text of
/// 11 pt at 11.04 pt (92 dots), of 10 pt at 9.96 and of 13 pt at 12.96, and an A4 page of
/// 11,906 by 16,838 twips as 595.32 by 841.92 pt (4,961 by 7,016 dots), as every page of
/// `tests/corpus/reference` is (#500). A size half a dot past a whole one goes up: Word
/// writes 10.5 pt as 10.56 (`E-advance-rounding-15`), 13.5 pt as 13.56 and a superscript
/// of 7.5 pt as 7.56 (`E-superscript-steps`), its words as tall in Calibri. No page of the
/// references comes to a tie.
#[cfg(feature = "pdf")]
pub(crate) fn on_dots(length: Pt) -> Pt {
    let dots = length.0 * DOTS_PER_INCH / 72.0;
    let below = dots.floor();
    // Sizes in half points come to a tie exactly, and lengths in twips, multiples of 1/20 pt,
    // within a few units in the last place: a millionth of a dot is far wider.
    let whole = if dots - below >= 0.5 - 1e-6 {
        below + 1.0
    } else {
        below
    };
    Pt(whole * 72.0 / DOTS_PER_INCH)
}

/// A position on the page, such as a margin, an indent or a tab stop, on whole dots, the
/// nearest, a tie down: Word starts a line 1,134 twips (472.5 dots) in at 472 dots, the one
/// tie of the references (#500).
pub(crate) fn position_on_dots(length: Pt) -> Pt {
    let dots = length.0 * DOTS_PER_INCH / 72.0;
    let below = dots.floor();
    // A tie within a millionth of a dot, as for `on_dots`.
    let whole = if dots - below > 0.5 + 1e-6 {
        below + 1.0
    } else {
        below
    };
    Pt(whole * 72.0 / DOTS_PER_INCH)
}

/// Half of `room` on whole dots, rounded down: what Word moves a centred line by, as the
/// title of `contract-ru` shows (887.5 dots moved by 887; #500).
pub(crate) fn half_down_on_dots(room: Pt) -> Pt {
    let dots = room.0 * DOTS_PER_INCH / 72.0 / 2.0;
    // A whole number of dots within a millionth stays whole.
    let whole = (dots + 1e-6).floor().max(0.0);
    Pt(whole * 72.0 / DOTS_PER_INCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "pdf")]
    fn dots(points: f64) -> f64 {
        on_dots(Pt(points)).0
    }

    #[test]
    fn positions_go_on_whole_dots_a_tie_down() {
        // Margins and indents as Word places lines (#500): 1,417 twips at 590 dots, 1,440 at
        // 600, 567 at 236, and the tie of 1,134 twips (472.5 dots) at 472.
        let at = |twips: f64| position_on_dots(Pt(twips / 20.0)).0;
        for (twips, written) in [
            (1_417.0, 70.8),
            (1_440.0, 72.0),
            (567.0, 28.32),
            (1_134.0, 56.64),
        ] {
            assert!((at(twips) - written).abs() < 1e-9, "{twips}: {}", at(twips));
        }
        // Just past a tie goes up.
        assert!((position_on_dots(Pt(56.71)).0 - 56.76).abs() < 1e-9);
        // Half the room of a centred line, rounded down: 887.5 dots move it by 887 (the room
        // 1,775 dots, 213 pt); a whole number of dots stays.
        assert!((half_down_on_dots(Pt(213.0)).0 - 106.44).abs() < 1e-9);
        assert!((half_down_on_dots(Pt(240.0)).0 - 120.0).abs() < 1e-9);
        assert!(half_down_on_dots(Pt(-1.0)).0.abs() < 1e-9);
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn sizes_go_on_whole_dots_as_word_writes_them() {
        // Font sizes, as Word's PDFs write them (`Tf`; #500).
        for (size, written) in [
            (9.0, 9.0),
            (10.0, 9.96),
            (11.0, 11.04),
            (12.0, 12.0),
            (13.0, 12.96),
            (18.0, 18.0),
            (24.0, 24.0),
        ] {
            assert!(
                (dots(size) - written).abs() < 1e-9,
                "{size}: {}",
                dots(size)
            );
        }
        // Page sizes from twips (A4, Letter, A5, a receipt), as the references give them.
        for (twips, written) in [
            (11_906.0, 595.32),
            (16_838.0, 841.92),
            (12_240.0, 612.0),
            (8_391.0, 419.52),
            (4_535.0, 226.8),
        ] {
            let points: f64 = twips / 20.0;
            assert!(
                (dots(points) - written).abs() < 1e-9,
                "{twips}: {}",
                dots(points)
            );
        }
        // A tie goes up, as Word writes 10.5 pt, 13.5 pt and a superscript of 7.5 pt.
        for (size, written) in [(10.5, 10.56), (13.5, 13.56), (7.5, 7.56)] {
            assert!(
                (dots(size) - written).abs() < 1e-9,
                "{size}: {}",
                dots(size)
            );
        }
        // A length a few units in the last place short of a tie is a tie: 18 times 0.15 pt is
        // 22.499999999999996 dots, written as 23 (2.76 pt).
        let near: f64 = 18.0 * 0.15;
        assert!((dots(near) - 2.76).abs() < 1e-9, "{}", dots(near));
        // Just short of a tie goes down.
        assert!((dots(2.69) - 2.64).abs() < 1e-9);
    }
}
