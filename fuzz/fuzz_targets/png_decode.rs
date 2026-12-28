//! Reads PNG files as `Image::from_bytes_with_parts` does, and writes a PDF that draws them: the
//! chunk reader, the decompression and its size checks, unfiltering, Adam7 interlacing
//! and the split into colour and alpha; and cuts a part out of them, which the last bytes of
//! the input choose.
//!
//! Each chunk's CRC is written anew before reading, so that a mutation of a chunk reaches
//! the code behind the CRC check; the unit tests check the CRC check itself.
#![no_main]

use libfuzzer_sys::fuzz_target;
use officewright_pdf::{Document, Image, ImageAllowance, ImagePart, PageSize, Pt, Uncut};

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The CRC-32 of PNG chunks (PNG specification, annex D).
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// `data` with the CRC of every whole chunk corrected.
fn with_crcs(data: &[u8]) -> Vec<u8> {
    let mut data = data.to_vec();
    let mut at = SIGNATURE.len();
    while let Some(length) = data
        .get(at..at + 4)
        .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
        .map(u32::from_be_bytes)
        .and_then(|length| usize::try_from(length).ok())
    {
        let end = at.saturating_add(8).saturating_add(length);
        let Some(crc) = data.get(at + 4..end).map(crc32) else {
            break;
        };
        let Some(slot) = data.get_mut(end..end + 4) else {
            break;
        };
        slot.copy_from_slice(&crc.to_be_bytes());
        at = end + 4;
    }
    data
}

fuzz_target!(|data: &[u8]| {
    if !data.starts_with(SIGNATURE) {
        return;
    }
    let number = |at: usize, below: u32| {
        let byte = data.get(data.len().wrapping_sub(at)).copied().unwrap_or(0);
        u32::from(byte) % below
    };
    let mut part = (0, 0);
    let mut allowance = ImageAllowance::default();
    let read = Image::from_bytes_with_parts(with_crcs(data), &mut allowance, |width, height| {
        let of = ImagePart::new(0, 0, width, height);
        let (x, y) = (number(1, width), number(2, height));
        let (width, height) = (width - x, height - y);
        part = (width - number(3, width), height - number(4, height));
        vec![of, ImagePart::new(x, y, part.0, part.1)]
    });
    let Ok(mut parts) = read else {
        return;
    };
    let image = parts.remove(0).expect("the whole image");
    // Writing copies what reading compressed; large images only slow the fuzzer down.
    if u64::from(image.width()) * u64::from(image.height()) > 1 << 20 {
        return;
    }
    let cut = match parts.remove(0) {
        Ok(cut) => cut,
        // Its rows are too long to cut, or the file takes long to unpack.
        Err(Uncut::Allowance) => return,
        Err(why) => panic!("a part of a PNG image is not cut: {why:?}"),
    };
    assert_eq!((cut.width(), cut.height()), part);
    let mut doc = Document::new();
    let Ok(page) = doc.add_page(PageSize::A4) else {
        return;
    };
    let mut draw = |image| page.draw_image(image, Pt(0.0), Pt(0.0), Pt(100.0), Pt(100.0));
    if draw(&image).is_ok() && draw(&cut).is_ok() {
        let _ = doc.to_bytes();
    }
});
