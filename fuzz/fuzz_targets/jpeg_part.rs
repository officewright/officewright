//! Cuts two parts out of a JPEG file as `Image::from_bytes_with_parts` does: reads the
//! Huffman-coded coefficients of its scans, sequential or progressive, once for both, replaces
//! what the blocks at the edges of each hold beyond it, and writes each as a file of its own.
//! The last eight bytes of the input, which a JPEG file may have after its end, choose the
//! parts. Each is the same without the other, and the file in the PDF must read as a JPEG file
//! again, and the same part be cut out of it.
#![no_main]

use libfuzzer_sys::fuzz_target;
use officewright_pdf::{Document, Image, ImageAllowance, ImagePart, PageSize, Pt, Uncut};

/// Which `size` pixels, and from which on, the bytes `from` and `share` take of `all`.
fn side(all: u32, from: u8, share: u8) -> (u32, u32) {
    let from = u32::from(from) * (all - 1) / 255;
    (from, 1 + u32::from(share) * (all - from - 1) / 255)
}

/// The parts of the image of `data` that `parts` names.
fn cut(
    data: &[u8],
    parts: impl FnOnce(u32, u32) -> Vec<ImagePart>,
) -> Option<Vec<Result<Image, Uncut>>> {
    let mut allowance = ImageAllowance::default();
    let read = Image::from_bytes_with_parts(data, &mut allowance, parts);
    read.ok().map(|(_, parts)| parts)
}

/// A PDF that draws `image`.
fn drawn(image: &Image) -> Vec<u8> {
    let mut doc = Document::new();
    let page = doc.add_page(PageSize::A4).expect("a page");
    page.draw_image(image, Pt(0.0), Pt(0.0), Pt(100.0), Pt(100.0))
        .expect("an image drawn");
    doc.to_bytes().expect("a PDF")
}

fuzz_target!(|data: &[u8]| {
    let Some(choice) = data.last_chunk::<8>() else {
        return;
    };
    if !data.starts_with(b"\xFF\xD8") {
        return;
    }
    let mut chosen = Vec::new();
    let Some(parts) = cut(data, |width, height| {
        chosen.extend(choice.as_chunks::<4>().0.iter().map(|bytes| {
            let (x, part_width) = side(width, bytes[0], bytes[2]);
            let (y, part_height) = side(height, bytes[1], bytes[3]);
            ImagePart::new(x, y, part_width, part_height)
        }));
        // The whole image is not cut.
        chosen.retain(|part| (part.width(), part.height()) != (width, height));
        chosen.clone()
    }) else {
        return;
    };
    assert_eq!(parts.len(), chosen.len());
    for (part, chosen) in parts.into_iter().zip(chosen) {
        let alone = cut(data, |_, _| vec![chosen]).expect("the file reads again");
        let part = match (part, &alone[0]) {
            (Ok(part), Ok(alone)) => {
                assert!(
                    drawn(&part) == drawn(alone),
                    "{chosen:?} beside another part"
                );
                part
            }
            (Err(Uncut::Allowance), _) => continue,
            (Err(why), Err(alone)) => {
                assert_eq!(why, *alone);
                continue;
            }
            (part, alone) => panic!("{chosen:?}: {part:?}, and {alone:?} alone"),
        };
        let (width, height) = (chosen.width(), chosen.height());
        assert_eq!((part.width(), part.height()), (width, height));
        let pdf = drawn(&part);
        let start = pdf
            .windows(3)
            .position(|bytes| bytes == b"\xFF\xD8\xFF")
            .expect("a JPEG file in the PDF");
        let end = pdf
            .windows(12)
            .rposition(|bytes| bytes == b"\xFF\xD9\nendstream")
            .expect("its end");
        let again = cut(&pdf[start..end + 2], |all_width, all_height| {
            let (left, top) = (all_width - width, all_height - height);
            assert!(left < 32 && top < 32);
            vec![ImagePart::new(left, top, width, height)]
        });
        assert!(again.expect("the cut file reads")[0].is_ok());
    }
});
