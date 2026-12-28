//! Stream objects and their compression.

use std::borrow::Cow;

use miniz_oxide::deflate::core::{
    CompressorOxide, TDEFLFlush, TDEFLStatus, compress_to_output, create_comp_flags_from_zip_params,
};
use miniz_oxide::inflate::decompress_to_vec_zlib_with_limit;

use crate::blocks::{Object, Placed, SideBySide};
use crate::parts::CUT_LEVEL;

/// How a [`Document`](crate::Document) stores the data of its streams: the content of
/// its pages, the programs and ToUnicode maps of its embedded fonts, and the samples and
/// soft masks of images decoded from PNG files or made of pixels. JPEG files, and the rows
/// of PNG files that go into the PDF as they are, are compressed either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Compression {
    /// Compressed with the Flate filter (zlib, ISO 32000-1, 7.4.4) wherever that makes a
    /// stream object smaller, the `/Filter` entry and the digits of `/Length` counted;
    /// streams of a few bytes stay as they are. Every PDF reader decompresses Flate, so
    /// this is the default.
    #[default]
    Flate,
    /// Stored as they are, so the page content can be read in a text editor.
    None,
}

/// zlib's own default level: close to the smallest output, at a fraction of the time of
/// the highest level.
const LEVEL: u8 = 6;

/// The level for the samples of pictures. Noise of a few values takes [`LEVEL`] over half a
/// second for each megabyte written, and this level a quarter of that; the filtered rows of
/// photographs take a third of its time and come out 2 % larger, screenshots a fifth.
const PICTURE_LEVEL: u8 = 3;

/// What compressed data adds to a stream's dictionary.
const FLATE_FILTER: &str = " /Filter /FlateDecode";

/// The digits of `n` in decimal, as `/Length` writes it.
fn digits(n: usize) -> usize {
    n.checked_ilog10().map_or(1, |log| log as usize + 1)
}

/// The dictionary and data of a stream object, without the object number: `/Length`,
/// `/Filter /FlateDecode` if the data was compressed, then `entries`, each of which
/// starts with a space.
pub(crate) fn stream_object(entries: &str, data: &[u8], compression: Compression) -> Vec<u8> {
    let compressed = match compression {
        Compression::Flate => compressed(data, usize::MAX, LEVEL),
        Compression::None => None,
    };
    let object = match &compressed {
        Some(compressed) => StreamObject::new(FLATE_FILTER, entries, compressed),
        None => StreamObject::new("", entries, data),
    };
    object.pieces().collect::<Vec<_>>().concat()
}

/// `data` compressed, if that makes the whole stream object smaller, the filter entry and
/// the digits of `/Length` counted too, and takes at most `room` bytes.
fn compressed(data: &[u8], room: usize, level: u8) -> Option<Vec<u8>> {
    // Longer than the data, it is of no use.
    zlib(data, room.min(data.len()), level).filter(|compressed| {
        compressed.len() + FLATE_FILTER.len() + digits(compressed.len())
            < data.len() + digits(data.len())
    })
}

/// The zlib stream of `data`; `None`, as soon as that shows, if it takes more than `room`
/// bytes.
fn zlib(data: &[u8], room: usize, level: u8) -> Option<Vec<u8>> {
    let mut out = Zlib::new(level, room);
    out.write(data)?;
    Some(out.finish(None)?.data)
}

/// A zlib stream that is compressed as its data comes, in the room it is given.
pub(crate) struct Zlib {
    compressor: CompressorOxide,
    /// Data that is not compressed yet: the compressor gets it in pieces of at least
    /// [`Self::PIECE`] bytes, since each call takes time of its own.
    waiting: Vec<u8>,
    /// The end of the stream so far, or all of it if there is no `placed`.
    stream: Vec<u8>,
    /// The blocks the stream begins with, if it is written side by side with others.
    placed: Option<Placed>,
    /// The bytes of the data so far.
    length: usize,
    room: usize,
}

impl Zlib {
    const PIECE: usize = 1 << 16;

    /// A stream compressed at `level`, of at most `room` bytes.
    pub(crate) fn new(level: u8, room: usize) -> Self {
        // A window of 15 bits asks for the zlib header; 0 is the default strategy.
        let flags = create_comp_flags_from_zip_params(level.into(), 15, 0);
        Self {
            compressor: CompressorOxide::new(flags),
            waiting: Vec::new(),
            stream: Vec::new(),
            placed: None,
            length: 0,
            room,
        }
    }

    /// The stream, written side by side with others in `blocks`, if there are any.
    pub(crate) fn placed_in(mut self, blocks: Option<&mut SideBySide>) -> Self {
        self.placed = blocks.map(SideBySide::stream);
        self
    }

    /// The blocks of the stream so far, if it is written side by side with others.
    pub(crate) fn placed(&self) -> Option<Placed> {
        self.placed
    }

    /// Moves the whole blocks of the stream so far to `blocks`, those of the last call.
    pub(crate) fn move_to(&mut self, blocks: Option<&mut SideBySide>) {
        if let (Some(placed), Some(blocks)) = (&mut self.placed, blocks) {
            blocks.take(placed, &mut self.stream);
        }
    }

    /// Adds `data`; `None`, as soon as that shows, if the stream takes more than its room.
    pub(crate) fn write(&mut self, data: &[u8]) -> Option<()> {
        self.length = self.length.checked_add(data.len())?;
        if self.waiting.len().saturating_add(data.len()) < Self::PIECE {
            self.waiting.extend_from_slice(data);
            return Some(());
        }
        let mut waiting = std::mem::take(&mut self.waiting);
        if !waiting.is_empty() {
            self.compress(&waiting, TDEFLFlush::None)?;
        }
        self.compress(data, TDEFLFlush::None)?;
        waiting.clear();
        self.waiting = waiting;
        Some(())
    }

    /// The bytes of the stream so far.
    pub(crate) fn written(&self) -> usize {
        self.placed.map_or(0, Placed::len) + self.stream.len()
    }

    /// The data, compressed, whether or not that makes it shorter; `None` if it takes more
    /// than the stream's room. Its whole blocks are moved to `blocks`, those of
    /// [`placed_in`](Self::placed_in).
    pub(crate) fn finish(mut self, blocks: Option<&mut SideBySide>) -> Option<Kept> {
        let waiting = std::mem::take(&mut self.waiting);
        if self.compress(&waiting, TDEFLFlush::Finish)? != TDEFLStatus::Done {
            return None;
        }
        self.move_to(blocks);
        self.stream.shrink_to_fit();
        Some(Kept {
            data: self.stream,
            placed: self.placed,
            decompressed: Some(self.length),
        })
    }

    /// Compresses `data`; `None` if the stream takes more than its room then.
    fn compress(&mut self, data: &[u8], flush: TDEFLFlush) -> Option<TDEFLStatus> {
        let room = self.room.saturating_sub(self.written() - self.stream.len());
        let stream = &mut self.stream;
        let (status, _) = compress_to_output(&mut self.compressor, data, flush, |part| {
            let fits = part.len() <= room.saturating_sub(stream.len());
            if fits {
                // A long stream grows by an eighth, since twice its bytes may be more than
                // there is memory for.
                if stream.capacity() - stream.len() < part.len() {
                    stream.reserve_exact(part.len().max(stream.len() / 8));
                }
                stream.extend_from_slice(part);
            }
            fits
        });
        matches!(status, TDEFLStatus::Okay | TDEFLStatus::Done).then_some(status)
    }
}

/// A stream object, without the object number: its dictionary and its data, which is not copied
/// for it.
pub(crate) struct StreamObject<'a> {
    /// The dictionary, up to where the data begins.
    head: Vec<u8>,
    /// The blocks the data begins with, if they are in the PDF already.
    placed: Option<Placed>,
    /// The data after them, in pieces.
    data: Vec<Cow<'a, [u8]>>,
}

impl<'a> StreamObject<'a> {
    /// The end-of-line before `endstream` is not part of /Length (ISO 32000-1, 7.3.8.1).
    const END: &'static [u8] = b"\nendstream";

    /// A stream object of `data` as it is, with the entry `filter` that says how it is
    /// compressed.
    pub(crate) fn new(filter: &str, entries: &str, data: impl Into<Cow<'a, [u8]>>) -> Self {
        Self::of_pieces(filter, entries, None, vec![data.into()])
    }

    /// As [`new`](Self::new), of the blocks in `placed` and the pieces of `data`.
    pub(crate) fn of_pieces(
        filter: &str,
        entries: &str,
        placed: Option<Placed>,
        data: Vec<Cow<'a, [u8]>>,
    ) -> Self {
        let length =
            placed.map_or(0, Placed::len) + data.iter().map(|data| data.len()).sum::<usize>();
        let head = format!("<< /Length {length}{filter}{entries} >>\nstream\n").into_bytes();
        Self { head, placed, data }
    }

    /// The bytes of the object one after another, but for the blocks that are in the PDF.
    pub(crate) fn pieces(&self) -> impl Iterator<Item = &[u8]> {
        let data = self.data.iter().map(AsRef::as_ref);
        [&self.head[..]].into_iter().chain(data).chain([Self::END])
    }

    /// The object with the number `id`, to write among others with blocks.
    pub(crate) fn numbered(&self, id: usize) -> Object {
        let end = [Self::END, b"\nendobj\n"];
        let data = self.data.iter().map(AsRef::as_ref);
        Object {
            id,
            before: [format!("{id} 0 obj\n").as_bytes(), &self.head].concat(),
            placed: self.placed,
            after: data.chain(end).collect::<Vec<_>>().concat(),
        }
    }
}

/// The samples of a picture, kept until the document is written, which may be long: as the
/// file stores them with [`Compression::Flate`], so that those that compress well take little
/// memory until then.
#[derive(PartialEq, Hash)]
pub(crate) struct Kept {
    /// The data, or what follows the blocks of it in `placed`.
    data: Vec<u8>,
    /// The blocks the data begins with, if they are in the PDF already. It is kept compressed
    /// then, and cannot be read here.
    placed: Option<Placed>,
    /// How long the data is decompressed, if it is kept compressed.
    decompressed: Option<usize>,
}

impl Kept {
    /// Keeps `data`; `None` if that takes more than `room` bytes, which shows once that many
    /// are compressed.
    pub(crate) fn within(data: Vec<u8>, room: usize) -> Option<Self> {
        let compressed = compressed(&data, room, PICTURE_LEVEL);
        if compressed.is_none() && data.len() > room {
            return None;
        }
        let decompressed = compressed.is_some().then_some(data.len());
        let mut data = compressed.unwrap_or(data);
        data.shrink_to_fit();
        Some(Self {
            data,
            placed: None,
            decompressed,
        })
    }

    /// Keeps `data`, filtered rows of a picture, compressed as parts cut out of such rows are,
    /// whether or not that makes it shorter; `None` if that takes more than `room` bytes, which
    /// shows once that many are compressed.
    pub(crate) fn compressed_within(data: &[u8], room: usize) -> Option<Self> {
        let mut stream = Zlib::new(CUT_LEVEL, room);
        stream.write(data)?;
        stream.finish(None)
    }

    /// Whether the data is kept compressed.
    pub(crate) fn is_compressed(&self) -> bool {
        self.decompressed.is_some()
    }

    /// The bytes of the data, decompressed.
    pub(crate) fn len(&self) -> usize {
        self.decompressed.unwrap_or(self.data.len())
    }

    /// The bytes of the data as it is kept.
    pub(crate) fn kept_len(&self) -> usize {
        self.placed.map_or(0, Placed::len) + self.data.len()
    }

    /// The data as it is kept, but for the blocks that are in the PDF.
    pub(crate) fn kept(&self) -> (Option<Placed>, &[u8]) {
        (self.placed, &self.data)
    }

    /// The bytes that the data takes, those in the PDF included.
    pub(crate) fn room(&self) -> usize {
        self.placed.map_or(0, Placed::len) + self.held()
    }

    /// The bytes of memory that the data takes beside the PDF.
    pub(crate) fn held(&self) -> usize {
        self.data.capacity()
    }

    /// The data, decompressed; `None` if it does not decompress, which what
    /// [`within`](Self::within) compressed always does.
    pub(crate) fn data(&self) -> Option<Cow<'_, [u8]>> {
        match self.decompressed {
            Some(length) => decompress_to_vec_zlib_with_limit(&self.data, length)
                .ok()
                .map(Cow::Owned),
            None => Some(Cow::Borrowed(&self.data)),
        }
    }

    /// The stream object of the data, as [`stream_object`] makes it but for the level it is
    /// compressed with.
    pub(crate) fn stream_object(
        &self,
        entries: &str,
        compression: Compression,
    ) -> StreamObject<'_> {
        let decompressed = match compression {
            Compression::None => self.data(),
            Compression::Flate => None,
        };
        match decompressed {
            Some(data) => StreamObject::new("", entries, data),
            None => {
                let filter = self.decompressed.map_or("", |_| FLATE_FILTER);
                let data = vec![Cow::Borrowed(&self.data[..])];
                StreamObject::of_pieces(filter, entries, self.placed, data)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use miniz_oxide::deflate::compress_to_vec_zlib;
    use miniz_oxide::inflate::decompress_to_vec_zlib;

    use super::*;

    /// The bytes of `object` one after another.
    fn bytes(object: &StreamObject<'_>) -> Vec<u8> {
        object.pieces().collect::<Vec<_>>().concat()
    }

    /// The dictionary and the data of a stream object.
    fn split(object: &[u8]) -> (String, &[u8]) {
        let text = String::from_utf8_lossy(object);
        let (dictionary, _) = text.split_once("\nstream\n").unwrap();
        let start = dictionary.len() + "\nstream\n".len();
        let end = object.len() - "\nendstream".len();
        assert!(object[end..].starts_with(b"\nendstream"));
        (dictionary.to_owned(), &object[start..end])
    }

    /// Bytes that hardly compress.
    fn noise(length: usize) -> Vec<u8> {
        let mut state = 1_u32;
        let next = |_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) as u8 & 0x3F
        };
        (0..length).map(next).collect()
    }

    #[test]
    fn compresses_to_the_stream_miniz_makes_in_the_room_it_has() {
        for data in [
            Vec::new(),
            vec![7],
            vec![7; 300_000],
            noise(300_000),
            [noise(40_000), vec![0; 100_000], noise(1000)].concat(),
        ] {
            for level in [CUT_LEVEL, PICTURE_LEVEL, LEVEL] {
                // What the lowest level makes of data depends on the pieces it comes in.
                let stream = match level {
                    CUT_LEVEL => zlib(&data, usize::MAX, level).unwrap(),
                    _ => compress_to_vec_zlib(&data, level),
                };
                assert_eq!(decompress_to_vec_zlib(&stream).unwrap(), data);
                assert_eq!(zlib(&data, stream.len(), level).as_ref(), Some(&stream));
                assert_eq!(zlib(&data, usize::MAX, level), Some(stream.clone()));
                assert_eq!(zlib(&data, stream.len() - 1, level), None);
            }
        }
    }

    #[test]
    fn compresses_data_that_comes_in_pieces() {
        let mut state = 1_u32;
        let mut noise = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) as u8
        };
        let data: Vec<u8> = (0..500_000).map(|_| noise()).collect();
        for piece in [1, 1000, Zlib::PIECE, 3 * Zlib::PIECE + 1] {
            let write = |room: usize| {
                let mut out = Zlib::new(CUT_LEVEL, room);
                let mut pieces = data.chunks(piece);
                let fits = pieces.all(|piece| {
                    let fits = out.write(piece).is_some();
                    // The stream grows by an eighth, or by what the compressor gives at once.
                    let (long, room) = (out.stream.len(), out.stream.capacity());
                    assert!(room <= long + (long / 8).max(1 << 17), "{room} for {long}");
                    fits
                });
                // No more waits than one piece, or what came at once.
                assert!(out.waiting.capacity() <= 2 * Zlib::PIECE.max(piece));
                (fits, out.finish(None), pieces.len())
            };
            let (fits, kept, _) = write(usize::MAX);
            let kept = kept.unwrap();
            assert!(fits, "{piece}");
            assert_eq!(kept.len(), data.len());
            // The room to grow is given back, since the parts wait for the PDF to be written.
            assert!(kept.room() < kept.data.len() + kept.data.len() / 100);
            let stream = kept.data;
            assert_eq!(decompress_to_vec_zlib(&stream).unwrap(), data);
            // Too little room shows long before the end.
            let (fits, kept, left) = write(100_000);
            assert!(!fits && kept.is_none(), "{piece}");
            assert!(left * piece > 200_000 || piece > 100_000, "{piece}: {left}");
            // The room of the stream is enough, and a byte less is not.
            assert!(write(stream.len()).1.is_some(), "{piece}");
            assert!(write(stream.len() - 1).1.is_none(), "{piece}");
        }
    }

    #[test]
    fn keeps_data_only_in_the_room_it_has() {
        // Data that compresses, and data that does not.
        for (data, compresses) in [(noise(5000), true), (vec![1, 2, 3], false)] {
            let kept = Kept::within(data.clone(), usize::MAX).unwrap();
            assert_eq!(kept.is_compressed(), compresses);
            let room = kept.data.len();
            assert_eq!(room < data.len(), compresses);
            let within = Kept::within(data.clone(), room).unwrap();
            assert_eq!(within.is_compressed(), compresses);
            assert_eq!(*within.data().unwrap(), data);
            assert!(Kept::within(data, room - 1).is_none());
        }
    }

    #[test]
    fn compresses_data_that_shrinks() {
        let data = "BT\n/F1 12 Tf\n72 700 Td\n(Hello, world) Tj\nET\n".repeat(20);
        let object = stream_object(" /Length1 7", data.as_bytes(), Compression::Flate);
        let (dictionary, stored) = split(&object);
        assert_eq!(
            dictionary,
            format!(
                "<< /Length {} /Filter /FlateDecode /Length1 7 >>",
                stored.len()
            )
        );
        assert!(stored.len() < data.len() / 4);
        assert_eq!(decompress_to_vec_zlib(stored).unwrap(), data.as_bytes());
    }

    #[test]
    fn stores_data_that_would_grow() {
        let data = b"BT (a) Tj ET";
        let object = stream_object("", data, Compression::Flate);
        assert_eq!(object, b"<< /Length 12 >>\nstream\nBT (a) Tj ET\nendstream");
        // Including no data at all.
        let object = stream_object("", b"", Compression::Flate);
        assert_eq!(object, b"<< /Length 0 >>\nstream\n\nendstream");
    }

    #[test]
    fn compresses_exactly_when_the_whole_object_gets_smaller() {
        // Data that hardly compresses: noise, then a run of zeros that grows by a byte at
        // a time, so that the zlib stream gets shorter than the data by about a byte more
        // each time. The noise is 40, 920 and 2000 bytes long: with 40 and 920 the choice
        // turns where the data passes 100 and 1000 bytes and `/Length` gains a digit.
        let mut state: u32 = 1;
        let noise: Vec<u8> = (0..2000)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (state >> 16) as u8
            })
            .collect();
        let mut stored_though_shorter = 0;
        let mut compressed = 0;
        for noise_len in [40, 920, 2000] {
            for zeros in 0..150 {
                let data = [&noise[..noise_len], &vec![0; zeros]].concat();
                let zlib = compress_to_vec_zlib(&data, LEVEL);
                let stored = stream_object("", &data, Compression::None);
                let mut flate = format!(
                    "<< /Length {} /Filter /FlateDecode >>\nstream\n",
                    zlib.len()
                )
                .into_bytes();
                flate.extend_from_slice(&zlib);
                flate.extend_from_slice(b"\nendstream");
                // The smaller of the two; at the same size, the data is stored, so there
                // is nothing to decompress.
                let expected = if flate.len() < stored.len() {
                    flate
                } else {
                    stored
                };
                let object = stream_object("", &data, Compression::Flate);
                assert!(object == expected, "{noise_len} + {zeros} bytes");
                if String::from_utf8_lossy(&object).contains("/Filter") {
                    compressed += 1;
                } else if zlib.len() < data.len() {
                    stored_though_shorter += 1;
                }
            }
        }
        assert!(
            stored_though_shorter > 0 && compressed > 0,
            "{stored_though_shorter} {compressed}"
        );
        // Across 100 bytes: 40 bytes of noise and 60 zeros compress to 80 bytes, which
        // with the filter entry and two digits of `/Length` is as long as the data with
        // three, so the data is stored; with 61 zeros compressing saves a byte.
        for (zeros, filtered) in [(60, false), (61, true)] {
            let data = [&noise[..40], &vec![0; zeros]].concat();
            assert_eq!(compress_to_vec_zlib(&data, LEVEL).len(), 80);
            let object = stream_object("", &data, Compression::Flate);
            assert_eq!(
                String::from_utf8_lossy(&object).contains("/Filter"),
                filtered,
                "{zeros} zeros"
            );
        }
    }

    #[test]
    fn kept_data_gives_the_stream_objects_of_the_data() {
        // No data, data that is stored either way, and data that compresses.
        for data in [&b""[..], b"BT (a) Tj ET", &[7; 5000]] {
            let kept = Kept::within(data.to_vec(), usize::MAX).unwrap();
            assert_eq!(kept.len(), data.len());
            assert_eq!(kept.data().unwrap(), data);
            let object = bytes(&kept.stream_object(" /Length1 7", Compression::None));
            assert_eq!(
                object,
                stream_object(" /Length1 7", data, Compression::None)
            );
            // Compressed whenever `stream_object` compresses the data, at a level of its own.
            let object = bytes(&kept.stream_object(" /Length1 7", Compression::Flate));
            let expected = stream_object(" /Length1 7", data, Compression::Flate);
            let ((entries, stored), (_, other)) = (split(&object), split(&expected));
            let compresses = other != data;
            assert_eq!(compresses, data.len() == 5000);
            let filter = if compresses { FLATE_FILTER } else { "" };
            let length = stored.len();
            assert_eq!(
                entries,
                format!("<< /Length {length}{filter} /Length1 7 >>")
            );
            match compresses {
                true => assert_eq!(decompress_to_vec_zlib(stored).unwrap(), data),
                false => assert_eq!(stored, data),
            }
        }
        let kept = Kept::within(vec![7; 1_000_000], usize::MAX).unwrap();
        assert!(kept.room() < 2000);
    }

    #[test]
    fn counts_the_digits_of_lengths() {
        assert_eq!(
            [0, 9, 10, 99, 100, 999, 1000, 12_345].map(digits),
            [1, 1, 2, 2, 3, 3, 4, 5]
        );
    }

    #[test]
    fn stores_data_as_it_is_without_compression() {
        let data = "0 0 Td\n".repeat(100);
        let object = stream_object("", data.as_bytes(), Compression::None);
        let (dictionary, stored) = split(&object);
        assert_eq!(dictionary, "<< /Length 700 >>");
        assert_eq!(stored, data.as_bytes());
    }
}
