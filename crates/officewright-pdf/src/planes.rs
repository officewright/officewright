//! The colour and the alpha of a PNG image apart, each still filtered as the file has it.
//!
//! A PNG filter works out each byte of a row from the bytes at the same place in the pixel
//! to the left, in the one above and in the one to the left of that (PNG specification,
//! 9.2), so the bytes of one place in the pixel take part in no other's. The filtered bytes
//! of some places alone are therefore the filtered rows of an image of those places alone,
//! with the same filter types. The PDF takes them with a PNG predictor (ISO 32000-1,
//! 7.4.4.4). What compresses well in the file so usually compresses well in the PDF, where
//! samples without their filter could be noise (#842). It does not where the file's rows
//! repeat at a distance that only the whole pixels keep within Flate's reach of 32 KB; an
//! `ImageAllowance` limits what such files take.

use std::ops::Range;

/// The rows of a PNG image without interlacing, with 8 or 16 bits a sample: each begins with
/// the byte of its filter type.
#[derive(Clone, Copy)]
pub(crate) struct Rows<'a> {
    pub(crate) data: &'a [u8],
    /// The pixels in a row.
    pub(crate) width: usize,
    pub(crate) channels: usize,
    /// The bytes of a sample, 1 or 2.
    pub(crate) bytes: usize,
}

impl Rows<'_> {
    /// The rows of `channels` alone, of which each sample keeps its high byte.
    pub(crate) fn plane(&self, channels: Range<usize>) -> Vec<u8> {
        // The layouts of the pixels there are, each with a loop of its own: colours and alpha
        // or alpha alone, of 8 and of 16 bits.
        match (self.channels, self.bytes, channels.start, channels.len()) {
            (4, 1, 0, 3) => self.kept::<4, 3>([0, 1, 2]),
            (4, 1, 3, 1) => self.kept::<4, 1>([3]),
            (2, 1, 0, 1) => self.kept::<2, 1>([0]),
            (2, 1, 1, 1) => self.kept::<2, 1>([1]),
            (4, 2, 0, 3) => self.kept::<8, 3>([0, 2, 4]),
            (4, 2, 3, 1) => self.kept::<8, 1>([6]),
            (2, 2, 0, 1) => self.kept::<4, 1>([0]),
            (2, 2, 1, 1) => self.kept::<4, 1>([2]),
            _ => Vec::new(),
        }
    }

    /// The rows with the bytes at the `places` of each pixel, which has `N` bytes, alone.
    fn kept<const N: usize, const K: usize>(&self, places: [usize; K]) -> Vec<u8> {
        let rows = self.data.chunks_exact(1 + self.width * N);
        let length = 1 + self.width * K;
        let mut plane = vec![0; rows.len() * length];
        for (row, kept) in rows.zip(plane.chunks_exact_mut(length)) {
            let (Some((filter, pixels)), Some((first, kept))) =
                (row.split_first(), kept.split_first_mut())
            else {
                continue;
            };
            *first = *filter;
            for (pixel, kept) in pixels.chunks_exact(N).zip(kept.chunks_exact_mut(K)) {
                for (byte, &place) in kept.iter_mut().zip(&places) {
                    *byte = pixel.get(place).copied().unwrap_or_default();
                }
            }
        }
        plane
    }
}

/// Calls `each` with each of the filtered `rows`, which have `length` bytes after that of
/// their filter type and `pixel` bytes a pixel (1 for less), once its filter is undone;
/// stops when `each` returns false.
pub(crate) fn unfiltered_rows(
    rows: &[u8],
    length: usize,
    pixel: usize,
    mut each: impl FnMut(&[u8]) -> bool,
) {
    let (mut row, mut previous) = (vec![0; length], vec![0; length]);
    for filtered in rows.chunks_exact(1 + length) {
        let Some((&filter, bytes)) = filtered.split_first() else {
            return;
        };
        row.copy_from_slice(bytes);
        crate::image::unfilter(filter, &mut row, &previous, pixel);
        if !each(&row) {
            return;
        }
        std::mem::swap(&mut previous, &mut row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `rows` rows of bytes that hardly repeat, each with one filter type after another.
    fn noise(rows: usize, length: usize) -> Vec<u8> {
        let mut state = 7_u32;
        let mut data = Vec::new();
        for row in 0..rows {
            data.push((row % 5) as u8);
            data.extend((0..length).map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (state >> 16) as u8
            }));
        }
        data
    }

    fn samples(plane: &[u8], width: usize, channels: usize) -> Vec<u8> {
        let mut samples = Vec::new();
        unfiltered_rows(plane, width * channels, channels, |row| {
            samples.extend_from_slice(row);
            true
        });
        samples
    }

    #[test]
    fn a_plane_holds_the_samples_of_its_channels() {
        for (channels, bytes) in [(4, 1), (2, 1), (4, 2), (2, 2)] {
            for width in [1, 2, 9] {
                let pixel = channels * bytes;
                let data = noise(12, width * pixel);
                let rows = Rows {
                    data: &data,
                    width,
                    channels,
                    bytes,
                };
                let whole = samples(&data, width, pixel);
                for kept in [0..channels - 1, channels - 1..channels] {
                    let expected: Vec<u8> = whole
                        .chunks(pixel)
                        .flat_map(|pixel| kept.clone().map(|channel| pixel[channel * bytes]))
                        .collect();
                    let plane = rows.plane(kept.clone());
                    assert_eq!(plane.len(), 12 * (1 + width * kept.len()));
                    assert_eq!(
                        samples(&plane, width, kept.len()),
                        expected,
                        "{channels} channels of {bytes} bytes, {width} pixels, {kept:?}"
                    );
                }
            }
        }
    }
}
