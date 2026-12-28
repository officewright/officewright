//! What a document of cropped pictures takes of memory as it becomes a PDF in memory: a binary of
//! its own, as it measures the memory of the whole process. Linux only, where `/proc` gives it.
#![cfg(target_os = "linux")]

use miniz_oxide::deflate::compress_to_vec_zlib;
use officewright_pdf::{Document, ImageFile, ImagePart, PageSize, Pt};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The resident memory of the process in bytes, and the most it has been.
fn memory() -> TestResult<[usize; 2]> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let mut sizes = [0; 2];
    for (size, name) in sizes.iter_mut().zip(["VmRSS:", "VmHWM:"]) {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        let kilobytes = line.and_then(|line| line.trim().strip_suffix(" kB"));
        *size = 1024 * kilobytes.ok_or("no size")?.parse::<usize>()?;
    }
    Ok(sizes)
}

/// The next number of a sequence of noise.
fn next(state: &mut u32) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    *state >> 8
}

/// A chunk of a PNG file: its length, type, data and CRC-32.
fn chunk(name: &[u8; 4], data: &[u8]) -> TestResult<Vec<u8>> {
    let mut chunk = u32::try_from(data.len())?.to_be_bytes().to_vec();
    chunk.extend(name);
    chunk.extend(data);
    let crc = name.iter().chain(data).fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
            (crc >> 1) ^ (0xEDB8_8320 * (crc & 1))
        })
    });
    chunk.extend((!crc).to_be_bytes());
    Ok(chunk)
}

/// A grey PNG file of 1024 by `height` pixels of noise, which does not compress.
fn png(height: u32) -> TestResult<Vec<u8>> {
    let mut state = 7;
    let mut rows = Vec::new();
    for _ in 0..height {
        rows.push(0);
        rows.extend((0..1024).map(|_| next(&mut state) as u8));
    }
    let mut header = 1024_u32.to_be_bytes().to_vec();
    header.extend(height.to_be_bytes());
    header.extend([8, 0, 0, 0, 0]);
    Ok([
        b"\x89PNG\r\n\x1A\n".to_vec(),
        chunk(b"IHDR", &header)?,
        chunk(b"IDAT", &compress_to_vec_zlib(&rows, 1))?,
        chunk(b"IEND", b"")?,
    ]
    .concat())
}

/// A grey JPEG file of `width` by `height` pixels, whose blocks are 128 bytes in memory and 55 in
/// the file: each has 63 AC coefficients of six bits, which all have the code 0.
fn jpeg(width: u16, height: u16) -> Vec<u8> {
    let mut file = b"\xFF\xD8\xFF\xDB\x00\x43\x00".to_vec();
    file.extend([1; 64]);
    file.extend(b"\xFF\xC0\x00\x0B\x08");
    file.extend(height.to_be_bytes());
    file.extend(width.to_be_bytes());
    file.extend(b"\x01\x01\x11\x00");
    for (table, symbol) in [(0x00, 0), (0x10, 6)] {
        file.extend([0xFF, 0xC4, 0, 20, table, 1]);
        file.extend([0; 15]);
        file.push(symbol);
    }
    file.extend(b"\xFF\xDA\x00\x08\x01\x01\x00\x00\x3F\x00");
    let (mut state, mut bits, mut count) = (7, 0_u64, 0);
    let mut put = |value: u32, length: u32, file: &mut Vec<u8>| {
        bits = bits << length | u64::from(value);
        count += length;
        while count >= 8 {
            count -= 8;
            let byte = (bits >> count) as u8;
            file.push(byte);
            if byte == 0xFF {
                file.push(0);
            }
        }
    };
    for _ in 0..u32::from(width / 8) * u32::from(height / 8) {
        put(0, 1, &mut file);
        for _ in 0..63 {
            put(next(&mut state) & 63, 7, &mut file);
        }
    }
    put(0x7F, 7, &mut file);
    file.extend(b"\xFF\xD9");
    file
}

/// Makes a PDF of `parts` of `file` in memory, and returns how many bytes it has and how many
/// more the process took for it.
fn grown(file: Vec<u8>, parts: &[ImagePart]) -> TestResult<[usize; 2]> {
    let mut doc = Document::new();
    let page = doc.add_page(PageSize::A4)?;
    let file = ImageFile::from_bytes(file)?;
    for &part in parts {
        let part = file.part(part).ok_or("no part")?;
        page.draw_image(&part, Pt(0.0), Pt(0.0), Pt(100.0), Pt(100.0))?;
    }
    drop(file);
    // The most there was so far is forgotten.
    std::fs::write("/proc/self/clear_refs", "5")?;
    let [before, _] = memory()?;
    let (pdf, uncut) = doc.into_bytes_naming_uncut()?;
    let [_, most] = memory()?;
    assert_eq!(uncut, []);
    Ok([pdf.len(), most.saturating_sub(before)])
}

#[test]
fn a_pdf_in_memory_takes_little_beside_what_it_holds() -> TestResult {
    // Allocations of so much are given back to the system when they are freed.
    const LARGE: usize = 34 << 20;
    // Two parts of nearly all of a file of 34 MiB, whose rows take as much.
    let parts = [1, 2].map(|x| ImagePart::new(x, 0, 1000, 34 << 10));
    let [length, most] = grown(png(34 << 10)?, &parts)?;
    assert!(length > 2 * LARGE - LARGE / 10);
    assert!(most < length + LARGE, "{most} bytes for a PDF of {length}");

    // The blocks of the image take 34 MiB, and three parts 14 MiB each: the blocks go as the
    // parts come.
    let parts = [1, 2, 3].map(|x| ImagePart::new(8 * x, 0, 4000, 4352));
    let [length, most] = grown(jpeg(4096, 4352), &parts)?;
    assert!(length > LARGE + LARGE / 10);
    assert!(most < length + LARGE, "{most} bytes for a PDF of {length}");
    Ok(())
}
