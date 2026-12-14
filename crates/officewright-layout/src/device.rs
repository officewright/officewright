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

#[cfg(test)]
mod tests {
    use super::*;

    fn dots(points: f64) -> f64 {
        on_dots(Pt(points)).0
    }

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
