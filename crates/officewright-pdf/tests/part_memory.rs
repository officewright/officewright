//! What the parts of cropped pictures take of memory as a document is saved: a binary of its
//! own, as it measures the memory of the whole process. Linux only, where `/proc` gives it.
#![cfg(target_os = "linux")]

use miniz_oxide::deflate::compress_to_vec_zlib;
use officewright_pdf::{Document, ImageFile, ImagePart, PageSize, Pt};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The resident memory of the process in bytes, and the most it has been.
fn memory() -> TestResult<[u64; 2]> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let mut sizes = [0; 2];
    for (size, name) in sizes.iter_mut().zip(["VmRSS:", "VmHWM:"]) {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        let kilobytes = line.and_then(|line| line.trim().strip_suffix(" kB"));
        *size = 1024 * kilobytes.ok_or("no size")?.parse::<u64>()?;
    }
    Ok(sizes)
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
fn noise(seed: u32, height: u32) -> TestResult<Vec<u8>> {
    let mut state = seed;
    let mut rows = Vec::new();
    for _ in 0..height {
        rows.push(0);
        rows.extend((0..1024).map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state.to_le_bytes()[1]
        }));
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

#[test]
fn the_parts_of_pictures_do_not_wait_in_memory_until_all_are_cut() -> TestResult {
    let mut doc = Document::new();
    let page = doc.add_page(PageSize::A4)?;
    for seed in 1..=32 {
        let part =
            ImageFile::from_bytes(noise(seed, 1024)?)?.part(ImagePart::new(24, 0, 1000, 1024));
        let part = part.ok_or("no part")?;
        page.draw_image(&part, Pt(0.0), Pt(0.0), Pt(100.0), Pt(100.0))?;
    }
    let [before, _] = memory()?;
    let uncut = doc.save_naming_uncut("/dev/null")?;
    let [_, most] = memory()?;
    assert_eq!(uncut, []);
    // The parts take 31 MiB, and one of them with the rows it is cut out of three.
    let grown = most.saturating_sub(before);
    assert!(grown < 12 << 20, "saving took {grown} bytes");

    // Fourteen parts of one file, nearly all of its 8 MiB each: 48 MiB of them are held at a
    // time, beside the last of these, its copy as it is written, and the rows.
    let mut doc = Document::new();
    let page = doc.add_page(PageSize::A4)?;
    let file = ImageFile::from_bytes(noise(33, 8192)?)?;
    for left in 1..=14 {
        let part = file.part(ImagePart::new(left, 0, 1000, 8192));
        let part = part.ok_or("no part")?;
        page.draw_image(&part, Pt(0.0), Pt(0.0), Pt(100.0), Pt(100.0))?;
    }
    let [before, _] = memory()?;
    let uncut = doc.save_naming_uncut("/dev/null")?;
    let [_, most] = memory()?;
    assert_eq!(uncut, []);
    let grown = most.saturating_sub(before);
    assert!(grown < 90 << 20, "saving took {grown} bytes");
    Ok(())
}
