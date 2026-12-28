//! What saving a document to a file takes of memory: a binary of its own, as it measures the
//! memory of the whole process. Linux only, where `/proc` gives it.
#![cfg(target_os = "linux")]

use officewright_pdf::{Document, Image, PageSize, Pt};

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

/// A JPEG file of one grey block with `length` bytes in its scan.
fn jpeg(number: u8, length: usize) -> Vec<u8> {
    let mut file = b"\xFF\xD8\xFF\xC0\0\x0B\x08\0\x08\0\x08\x01\x01\x11\0".to_vec();
    file.extend(b"\xFF\xDA\0\x08\x01\x01\0\0\x3F\0");
    file.resize(file.len() + length, number);
    file.extend(b"\xFF\xD9");
    file
}

#[test]
fn a_document_saved_to_a_file_is_not_built_in_memory() -> TestResult {
    let mut doc = Document::new();
    let page = doc.add_page(PageSize::A4)?;
    for number in 0..12 {
        let image = Image::from_bytes(jpeg(number, 8 << 20))?;
        page.draw_image(&image, Pt(0.0), Pt(0.0), Pt(100.0), Pt(100.0))?;
    }
    let [before, _] = memory()?;
    doc.save("/dev/null")?;
    let [_, most] = memory()?;
    // The images take 96 MiB, and each is copied as it is written.
    let grown = most.saturating_sub(before);
    assert!(grown < 32 << 20, "saving took {grown} bytes");
    Ok(())
}
