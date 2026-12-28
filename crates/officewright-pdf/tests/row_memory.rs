//! What a large picture takes of memory whose parts are cut as a document is saved: a binary of
//! its own, as it measures the memory of the whole process. Linux only, where `/proc` gives it.
#![cfg(target_os = "linux")]

use miniz_oxide::deflate::compress_to_vec_zlib;
use officewright_pdf::{Document, ImageAllowance, ImageFile, ImagePart, PageSize, Pt};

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
fn a_picture_that_large_parts_are_cut_out_of_is_not_decompressed_in_memory() -> TestResult {
    let mut doc = Document::new();
    let page = doc.add_page(PageSize::A4)?;
    let file = ImageFile::from_bytes(noise(1, 24 << 10)?)?;
    for part in 0..8 {
        let part = file.part(ImagePart::new(128 * part, 0, 128, 24 << 10));
        let part = part.ok_or("no part")?;
        page.draw_image(&part, Pt(0.0), Pt(0.0), Pt(100.0), Pt(100.0))?;
    }
    doc.set_image_allowance(ImageAllowance::default().with_held(4 << 20));
    // From here on the most is that of saving, without what making the file took.
    std::fs::write("/proc/self/clear_refs", "5")?;
    let [before, _] = memory()?;
    let uncut = doc.save_naming_uncut("/dev/null")?;
    let [_, most] = memory()?;
    assert_eq!(uncut, []);
    // The rows alone would take 24 MiB; two parts at a time, of 3 MiB each, are held.
    let grown = most.saturating_sub(before);
    assert!(grown < 22 << 20, "saving took {grown} bytes");
    Ok(())
}
