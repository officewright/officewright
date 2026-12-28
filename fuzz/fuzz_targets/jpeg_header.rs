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
/// the frame and the scans, restart intervals, a JFIF header without a thumbnail and Adobe's
/// segment, that no marker but the restart markers is in its coded data, and that nothing follows
/// its end of image.
fn check(jpeg: &[u8]) {
    assert!(jpeg.starts_with(b"\xFF\xD8"));
    let mut at = 2;
    while at < jpeg.len() {
        assert_eq!(jpeg[at], 0xFF, "bytes between segments, at {at}");
        let code = jpeg[at + 1];
        if code == 0xD9 {
            assert_eq!(at + 2, jpeg.len(), "bytes after the end of image");
            return;
        }
        let length = usize::from(u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]));
        let segment = &jpeg[at + 4..at + 2 + length.max(2)];
        match code {
            0xC0..=0xC2 | 0xC4 | 0xDA | 0xDB | 0xDD => {}
            0xE0 => assert!(
                segment.len() == 14 && segment.starts_with(b"JFIF\0") && segment.ends_with(&[0, 0])
            ),
            0xEE => assert!(segment.len() == 12 && segment.starts_with(b"Adobe")),
            _ => panic!("a segment FF{code:02X} at {at}"),
        }
        at += 2 + length.max(2);
        if code == 0xDA {
            // To the next marker, or the end of a file that ends early.
            while let Some(marker) = jpeg[at..].iter().position(|&byte| byte == 0xFF) {
                let after = jpeg[at + marker..].iter().position(|&byte| byte != 0xFF);
                match after.map(|after| (after, jpeg[at + marker + after])) {
                    None => return,
                    Some((after, 0x00 | 0xD0..=0xD7)) => at += marker + after + 1,
                    Some(_) => {
                        at += marker;
                        break;
                    }
                }
            }
            if !jpeg[at..].starts_with(&[0xFF]) {
                return;
            }
        }
    }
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
    check(jpeg);
    // Its size, its components and whether they are inverted are in the PDF too.
    let again = Image::from_bytes(jpeg).expect("the file in the PDF reads");
    assert!(drawn(&again) == pdf, "another image");
});
