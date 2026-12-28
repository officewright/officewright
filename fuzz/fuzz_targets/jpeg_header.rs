//! Reads JPEG files as `Image::from_bytes` does: the markers, the segments and their
//! lengths, the frame header, Adobe's APP14 segment and every scan header with its
//! components and, in a progressive frame, the coefficients and bits it codes, walking
//! the coded data between the scans; then writes a PDF that draws them. The JPEG file in it
//! must hold nothing but what a decoder needs, and read as the same image.
#![no_main]

use libfuzzer_sys::fuzz_target;
use officewright_pdf::{Document, Image, PageSize, Pt};

/// A PDF that draws `image`.
fn drawn(image: &Image) -> Vec<u8> {
    let mut doc = Document::new();
    let page = doc.add_page(PageSize::A4).expect("a page");
    page.draw_image(image, Pt(0.0), Pt(0.0), Pt(100.0), Pt(100.0))
        .expect("an image drawn");
    doc.to_bytes().expect("a PDF")
}

/// The JPEG file in `pdf`, which holds one image.
fn jpeg_file(pdf: &[u8]) -> &[u8] {
    let find = |text: &[u8]| {
        let found = pdf.windows(text.len()).position(|at| at == text);
        found.expect("an image object")
    };
    let filter = find(b" /Filter /DCTDecode ");
    let length = pdf[..filter]
        .rsplit(|&byte| byte == b' ')
        .next()
        .expect("a length");
    let length = std::str::from_utf8(length).expect("digits");
    let length: usize = length.parse().expect("a length");
    let end = pdf[filter..].windows(8).position(|at| at == b"\nstream\n");
    let start = filter + end.expect("a stream") + 8;
    &pdf[start..start + length]
}

/// Checks that `jpeg` has nothing between its segments, and no segments but tables, headers of
/// the frame and the scans, restart intervals, a JFIF header without a thumbnail, Adobe's segment
/// and one for arithmetic coding that libjpeg fails on, and that nothing follows its end of image.
/// Returns whether it has Adobe's segment before its first scan.
fn check(jpeg: &[u8]) -> bool {
    assert!(jpeg.starts_with(b"\xFF\xD8"));
    let (mut adobe, mut scanned) = (false, false);
    let mut at = 2;
    while at < jpeg.len() {
        assert_eq!(jpeg[at], 0xFF, "bytes between segments, at {at}");
        let code = jpeg[at + 1];
        if code == 0xD9 {
            assert_eq!(at + 2, jpeg.len(), "bytes after the end of image");
            return adobe;
        }
        let length = jpeg.get(at + 2..at + 4);
        let length = length.map(|length| usize::from(u16::from_be_bytes([length[0], length[1]])));
        let segment = length.and_then(|length| jpeg.get(at + 4..at + 2 + length.max(2)));
        let (Some(length), Some(segment)) = (length, segment) else {
            // The file ends in a table.
            assert!(matches!(code, 0xC4 | 0xCC | 0xDA | 0xDB | 0xDD));
            return adobe;
        };
        match code {
            0xC0..=0xC2 | 0xC4 | 0xDA | 0xDB | 0xDD => {}
            0xCC => assert!(
                length != segment.len() + 2
                    || segment.len() % 2 == 1
                    || segment.chunks(2).any(|value| {
                        value[0] >= 32 || value[0] < 16 && value[1] & 15 > value[1] >> 4
                    })
            ),
            0xE0 => assert!(
                segment.len() == 14 && segment.starts_with(b"JFIF\0") && segment.ends_with(&[0, 0])
            ),
            0xEE => {
                assert!(segment.len() == 12 && segment.starts_with(b"Adobe"));
                adobe |= !scanned;
            }
            _ => panic!("a segment FF{code:02X} at {at}"),
        }
        at += 2 + length.max(2);
        if code == 0xDA {
            scanned = true;
            // To the next marker that is not part of the coded data, or the end of a file that
            // ends early. libjpeg skips markers up to 0xBF where it expects a restart marker.
            loop {
                let Some(marker) = jpeg[at..].iter().position(|&byte| byte == 0xFF) else {
                    return adobe;
                };
                at += marker;
                let Some(after) = jpeg[at..].iter().position(|&byte| byte != 0xFF) else {
                    return adobe;
                };
                if !matches!(jpeg[at + after], 0x00..=0xBF | 0xD0..=0xD7) {
                    break;
                }
                at += after + 1;
            }
        }
    }
    adobe
}

fuzz_target!(|data: &[u8]| {
    if !data.starts_with(b"\xFF\xD8") {
        return;
    }
    let Ok(image) = Image::from_bytes(data) else {
        return;
    };
    let pdf = drawn(&image);
    let jpeg = jpeg_file(&pdf);
    let adobe = check(jpeg);
    // Its size, its components and whether they are inverted are in the PDF too. An Adobe
    // segment that is too short for libjpeg says that they are, and is left out.
    let again = Image::from_bytes(jpeg).expect("the file in the PDF reads");
    let inverted = b"/Decode [1 0 ";
    let inverted = pdf.windows(inverted.len()).any(|at| at == inverted);
    assert!(inverted && !adobe || drawn(&again) == pdf, "another image");
});
