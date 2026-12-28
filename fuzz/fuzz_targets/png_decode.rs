//! Reads PNG files as `Image::from_bytes_with_parts` does, and writes a PDF that draws them: the
//! chunk reader, the decompression and its size checks, unfiltering, Adam7 interlacing
//! and the split into colour and alpha; and cuts two parts out of them, which the last bytes of
//! the input choose. A document that cuts the same parts as it is written, row by row or in
//! several readings where few bytes of them are held at a time, must hold the same. Where the
//! rows of the file go into the PDF as they are, bytes after their stream stay out of it.
//!
//! Each chunk's CRC is written anew before reading, so that a mutation of a chunk reaches
//! the code behind the CRC check; the unit tests check the CRC check itself.
#![no_main]

use libfuzzer_sys::fuzz_target;
use officewright_pdf::{
    Document, Image, ImageAllowance, ImageFile, ImagePart, PageSize, Pt, Uncut,
};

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

/// A PDF that draws `images` and holds `held` bytes of their parts at a time, the same however it
/// is written.
fn drawn(images: &[Image], held: usize) -> Vec<u8> {
    let mut doc = Document::new();
    let page = doc.add_page(PageSize::A4).expect("a page");
    for image in images {
        page.draw_image(image, Pt(0.0), Pt(0.0), Pt(100.0), Pt(100.0))
            .expect("an image drawn");
    }
    doc.set_image_allowance(ImageAllowance::default().with_held(held));
    let mut pdf = Vec::new();
    let uncut = doc.write_naming_uncut(&mut pdf).expect("a PDF");
    assert_eq!(uncut, []);
    let (in_memory, uncut) = doc.into_bytes_naming_uncut().expect("a PDF in memory");
    assert_eq!(uncut, []);
    assert!(in_memory == pdf, "the PDF in memory is another");
    pdf
}

/// Where the objects of `pdf` are, by the entries of its cross-reference table, the first that of
/// object 1.
fn objects(pdf: &[u8]) -> Vec<&[u8]> {
    const HEAD: &[u8] = b"xref\n0 ";
    let table = pdf.windows(HEAD.len()).rposition(|bytes| bytes == HEAD);
    let table = table.expect("a cross-reference table");
    let mut lines = pdf[table..].split_inclusive(|&byte| byte == b'\n').skip(3);
    let offsets: Vec<usize> = lines
        .by_ref()
        .take_while(|line| line.ends_with(b" 00000 n\r\n"))
        .map(|line| {
            let offset = std::str::from_utf8(&line[..10]).expect("digits");
            offset.parse().expect("an offset")
        })
        .collect();
    let mut starts = [&offsets[..], &[table]].concat();
    starts.sort_unstable();
    let end = |start: usize| starts[starts.partition_point(|&other| other <= start)];
    offsets.iter().map(|&at| &pdf[at..end(at)]).collect()
}

/// The objects of `pdf` in the order of their numbers, but for those that say nothing: a part to
/// be cut has a number for an alpha it may not have. Each has its place among them for its
/// number, and so have the references of its dictionary.
fn without_numbers(pdf: &[u8]) -> Vec<Vec<u8>> {
    let objects = objects(pdf);
    let says_something = |object: &&[u8]| !object.ends_with(b" 0 obj\nnull\nendobj\n");
    let mut places = vec![None];
    let mut count = 0;
    places.extend(objects.iter().map(|object| {
        says_something(object).then(|| {
            count += 1;
            count
        })
    }));
    let place = |number: &str| {
        let number: usize = number.parse().expect("an object's number");
        places[number].expect("a reference to an object that says something")
    };
    let objects = objects.into_iter().filter(says_something);
    objects
        .map(|object| {
            // The data of a stream stays as it is.
            let data = object.windows(8).position(|bytes| bytes == b"\nstream\n");
            let (dictionary, data) = object.split_at(data.unwrap_or(object.len()));
            let dictionary = String::from_utf8_lossy(dictionary);
            let mut words: Vec<String> = dictionary.split(' ').map(str::to_owned).collect();
            for at in 2..words.len() {
                let names = words[at].starts_with('R') || words[at].starts_with("obj\n");
                if names && words[at - 1] == "0" {
                    let number = words[at - 2].trim_start_matches(|c: char| !c.is_ascii_digit());
                    let before = words[at - 2].len() - number.len();
                    let number = place(number);
                    words[at - 2].truncate(before);
                    words[at - 2].push_str(&number.to_string());
                }
            }
            [words.join(" ").as_bytes(), data].concat()
        })
        .collect()
}

/// The PNG file `file` with `data` in the place of its image data, in two chunks.
fn with_data(file: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = SIGNATURE.to_vec();
    let mut data = Some(data);
    let mut at = SIGNATURE.len();
    while let Some(length) = file.get(at..at + 4) {
        let length = u32::from_be_bytes(length.try_into().expect("four bytes"));
        let end = at + 12 + usize::try_from(length).expect("a length");
        if &file[at + 4..at + 8] != b"IDAT" {
            out.extend(&file[at..end]);
        } else if let Some(data) = data.take() {
            for data in [&data[..data.len() / 2], &data[data.len() / 2..]] {
                out.extend(u32::try_from(data.len()).expect("a length").to_be_bytes());
                out.extend(b"IDAT");
                out.extend(data);
                out.extend([0; 4]);
            }
        }
        if &file[at + 4..at + 8] == b"IEND" {
            break;
        }
        at = end;
    }
    with_crcs(&out)
}

/// Checks that the image data in `pdf`, which draws the image of the PNG file `file` with the rows
/// it has, is all that it needs: with other bytes after it, it gives the same PDF.
fn check_data(file: &[u8], pdf: &[u8]) {
    let objects = objects(pdf);
    let image = objects.iter().find(|object| {
        let entry = b"/Subtype /Image ";
        object.windows(entry.len()).any(|bytes| bytes == entry)
    });
    let image = image.expect("an image object");
    let start = image.windows(8).position(|bytes| bytes == b"\nstream\n");
    let data = &image[start.expect("a stream") + 8..];
    let data = data
        .strip_suffix(b"\nendstream\nendobj\n")
        .expect("its end");
    let more = with_data(file, &[data, b"not of the image"].concat());
    // The data may be shorter than that of the file, and give less room for an alpha.
    if let Ok(image) = Image::from_bytes(more) {
        assert!(drawn(&[image], usize::MAX) == pdf, "another image");
    }
}

fuzz_target!(|data: &[u8]| {
    if !data.starts_with(SIGNATURE) {
        return;
    }
    let number = |at: usize, below: u32| {
        let byte = data.get(data.len().wrapping_sub(at)).copied().unwrap_or(0);
        u32::from(byte) % below
    };
    let file = with_crcs(data);
    let mut chosen = Vec::new();
    let mut allowance = ImageAllowance::default();
    let read = Image::from_bytes_with_parts(file.as_slice(), &mut allowance, |width, height| {
        let of = ImagePart::new(0, 0, width, height);
        let (x, y) = (number(1, width), number(2, height));
        let (width, height) = (width - x, height - y);
        let (width, height) = (width - number(3, width), height - number(4, height));
        chosen = vec![
            ImagePart::new(x, y, width, height),
            ImagePart::new(0, 0, width, height),
        ];
        [&[of], chosen.as_slice()].concat()
    });
    let Ok(mut parts) = read else {
        return;
    };
    let image = parts.remove(0).expect("the whole image");
    // Writing copies what reading compressed; large images only slow the fuzzer down.
    if u64::from(image.width()) * u64::from(image.height()) > 1 << 20 {
        return;
    }
    let mut cut = Vec::new();
    for (part, chosen) in parts.into_iter().zip(&chosen) {
        let part = match part {
            Ok(part) => part,
            // Its rows are too long to cut, or the file takes long to unpack.
            Err(Uncut::Allowance) => return,
            Err(why) => panic!("a part of a PNG image is not cut: {why:?}"),
        };
        let size = (part.width(), part.height());
        assert_eq!(size, (chosen.width(), chosen.height()));
        cut.push(part);
    }
    let pdf = drawn(&[image], usize::MAX);
    // Neither an alpha channel nor interlacing (PNG specification, 11.2.2).
    if matches!(file[25], 0 | 2 | 3) && file[28] == 0 {
        check_data(&file, &pdf);
    }
    let file = ImageFile::from_bytes(file).expect("the file reads again");
    let to_cut: Vec<Image> = chosen
        .iter()
        .map(|&part| file.part(part).expect("a part inside the image"))
        .collect();
    let at_once = without_numbers(&drawn(&cut, usize::MAX));
    let as_written = without_numbers(&drawn(&to_cut, 1 << number(5, 20)));
    assert!(at_once == as_written, "{chosen:?}");
});
