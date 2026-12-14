//! Word's device grid: the 600 dots per inch of the printer it exports its PDFs through, on
//! which it puts the sizes of the text and the pages it writes (#500).

use officewright_core::Pt;

/// The dots in an inch of Word's printer, Microsoft Print to PDF.
const DOTS_PER_INCH: f64 = 600.0;

/// `length` on whole dots, the nearest, a tie down. Word writes text of 11 pt at 11.04 pt
/// (92 dots), of 10 pt at 9.96 and of 13 pt at 12.96, and an A4 page of 11,906 by 16,838
/// twips as 595.32 by 841.92 pt (4,961 by 7,016 dots), as every page of
/// `tests/corpus/reference` is (#500). A tie goes down, as at the one place Word shows one,
/// a line starting 1,134 twips (472.5 dots) in; whether it goes to the even dot instead is
/// not known.
pub(crate) fn on_dots(length: Pt) -> Pt {
    let dots = length.0 * DOTS_PER_INCH / 72.0;
    let below = dots.floor();
    // Lengths in twips, multiples of 1/20 pt, come to a tie within a few units in the last
    // place: a millionth of a dot is far wider.
    let whole = if dots - below <= 0.5 + 1e-6 {
        below
    } else {
        below + 1.0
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
        // A tie goes down: 1,134 twips are 472.5 dots, written as 472 (56.64 pt).
        assert!((dots(1134.0 / 20.0) - 56.64).abs() < 1e-9);
        // Just past a tie goes up.
        assert!((dots(56.71) - 56.76).abs() < 1e-9);
    }
}
