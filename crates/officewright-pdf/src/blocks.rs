//! Streams that are written side by side at the end of a PDF in memory, and stand there one after
//! another once all are written: the parts that one reading of an image file cuts are in no other
//! place in memory than where they stay.

/// The bytes of a block of a stream.
pub(crate) const BLOCK: usize = 1 << 16;

/// A PDF in memory whose end is the blocks of several streams, in the order they were filled.
pub(crate) struct SideBySide {
    pdf: Vec<u8>,
    /// Where the blocks begin.
    start: usize,
    /// What each block is of: its stream, and how many blocks of that are before it. `None` if
    /// it is free.
    owners: Vec<Option<(usize, usize)>>,
    /// The blocks that are free.
    free: Vec<usize>,
    /// How many streams there are.
    streams: usize,
}

/// The beginning of a stream: its blocks in a [`SideBySide`]. What follows them is less than a
/// block, and is kept with this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Placed {
    stream: usize,
    blocks: usize,
}

impl Placed {
    /// The bytes of the blocks.
    pub(crate) fn len(self) -> usize {
        self.blocks * BLOCK
    }
}

/// An object to write among others: its number, what is before the blocks of its stream, those
/// blocks if it has any, and what is after them.
pub(crate) struct Object {
    pub(crate) id: usize,
    pub(crate) before: Vec<u8>,
    pub(crate) placed: Option<Placed>,
    pub(crate) after: Vec<u8>,
}

impl Object {
    /// The object `null` with the number `id`.
    pub(crate) fn null(id: usize) -> Self {
        Self {
            id,
            before: format!("{id} 0 obj\nnull\nendobj\n").into_bytes(),
            placed: None,
            after: Vec::new(),
        }
    }

    fn placed(&self) -> usize {
        self.placed.map_or(0, Placed::len)
    }
}

impl SideBySide {
    /// Streams at the end of `pdf`, none yet.
    pub(crate) fn new(pdf: Vec<u8>) -> Self {
        Self {
            start: pdf.len(),
            pdf,
            owners: Vec::new(),
            free: Vec::new(),
            streams: 0,
        }
    }

    /// The bytes of memory that the PDF and the blocks take.
    #[cfg(test)]
    pub(crate) fn taken(&self) -> usize {
        self.pdf.len()
    }

    /// A new stream without a block.
    pub(crate) fn stream(&mut self) -> Placed {
        self.streams += 1;
        Placed {
            stream: self.streams - 1,
            blocks: 0,
        }
    }

    /// Moves the whole blocks that `data` begins with, which follows those in `placed`, here.
    pub(crate) fn take(&mut self, placed: &mut Placed, data: &mut Vec<u8>) {
        let blocks = data.len() / BLOCK;
        let whole = blocks * BLOCK;
        if blocks == 0 {
            return;
        }
        for block in data.chunks_exact(BLOCK) {
            let owner = Some((placed.stream, placed.blocks));
            match self.free.pop() {
                Some(at) => {
                    self.put(self.start + at * BLOCK, block);
                    if let Some(free) = self.owners.get_mut(at) {
                        *free = owner;
                    }
                }
                None => {
                    self.pdf.extend_from_slice(block);
                    self.owners.push(owner);
                }
            }
            placed.blocks += 1;
        }
        data.drain(..whole);
    }

    /// Frees the blocks of a stream that will be in no object, for those of others.
    pub(crate) fn discard(&mut self, placed: Placed) {
        for (at, owner) in self.owners.iter_mut().enumerate() {
            if owner.is_some_and(|(stream, _)| stream == placed.stream) {
                *owner = None;
                self.free.push(at);
            }
        }
    }

    /// The PDF with `objects` one after another instead of the blocks, those of streams that are
    /// in none of them dropped. Calls `start` with the number and the offset of each.
    pub(crate) fn finish(
        mut self,
        objects: &[Object],
        mut start: impl FnMut(usize, u64),
    ) -> Vec<u8> {
        let placed = self.sort(objects);
        self.pdf.truncate(self.start + placed);
        // What goes before, between and after the blocks moves them back, the last ones first:
        // none is written over before it has moved.
        let around = objects.iter().map(|o| o.before.len() + o.after.len());
        let mut end = self.start + placed + around.sum::<usize>();
        self.pdf.resize(end, 0);
        let mut from = self.start + placed;
        for object in objects.iter().rev() {
            let length = object.placed();
            end -= object.after.len();
            self.put(end, &object.after);
            from -= length;
            end -= length;
            self.pdf.copy_within(from..from + length, end);
            end -= object.before.len();
            self.put(end, &object.before);
            start(object.id, u64::try_from(end).unwrap_or(u64::MAX));
        }
        self.pdf
    }

    fn put(&mut self, at: usize, bytes: &[u8]) {
        if let Some(place) = self.pdf.get_mut(at..at + bytes.len()) {
            place.copy_from_slice(bytes);
        }
    }

    /// Puts the blocks of each stream one after another, the streams in the order of `objects`,
    /// before those of all other streams, and returns how many bytes they are.
    fn sort(&mut self, objects: &[Object]) -> usize {
        let mut starts = vec![None; self.streams];
        let mut place = 0;
        for placed in objects.iter().filter_map(|object| object.placed) {
            if let Some(start) = starts.get_mut(placed.stream) {
                *start = Some(place);
                place += placed.blocks;
            }
        }
        let sorted = place;
        // Where each block goes.
        let owners = self.owners.iter();
        let mut places: Vec<usize> = owners
            .map(|owner| {
                let written = owner.and_then(|(stream, nth)| Some((*starts.get(stream)?)? + nth));
                written.unwrap_or_else(|| {
                    place += 1;
                    place - 1
                })
            })
            .collect();
        for at in 0..places.len() {
            // Each step puts a block where it stays.
            while let Some(&place) = places.get(at).filter(|&&place| place != at) {
                self.swap(at, place);
                places.swap(at, place);
            }
        }
        sorted * BLOCK
    }

    /// Swaps two blocks.
    fn swap(&mut self, one: usize, other: usize) {
        let (first, second) = (one.min(other), one.max(other));
        let blocks = self.pdf.get_mut(self.start..).unwrap_or_default();
        let Some((before, after)) = blocks.split_at_mut_checked(second * BLOCK) else {
            return;
        };
        let first = before.get_mut(first * BLOCK..(first + 1) * BLOCK);
        if let (Some(first), Some(second)) = (first, after.get_mut(..BLOCK)) {
            first.swap_with_slice(second);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Streams of the given `lengths`, whose blocks are filled in turns, become objects in the
    /// order of `written`; the others are dropped, those of an even number after some turns.
    /// Returns how much memory all took at most.
    fn placed(lengths: &[usize], written: &[usize]) -> usize {
        let mut state = 7_u32;
        let data: Vec<Vec<u8>> = lengths
            .iter()
            .map(|&length| {
                let bytes = (0..length).map(|_| {
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    (state >> 16) as u8
                });
                bytes.collect()
            })
            .collect();
        let before = b"%PDF".to_vec();
        let mut blocks = SideBySide::new(before.clone());
        let mut streams: Vec<_> = data
            .iter()
            .map(|data| (blocks.stream(), Vec::new(), data.chunks(40_000)))
            .collect();
        for turn in 0.. {
            let mut any = false;
            for (stream, (placed, own, rest)) in streams.iter_mut().enumerate() {
                if turn == 4 && stream % 2 == 0 && !written.contains(&stream) {
                    blocks.discard(*placed);
                    *rest = [].chunks(1);
                }
                if let Some(piece) = rest.next() {
                    own.extend_from_slice(piece);
                    blocks.take(placed, own);
                    assert!(own.len() < BLOCK);
                    any = true;
                }
            }
            if !any {
                break;
            }
        }
        let length = blocks.pdf.len();
        let mut objects = Vec::new();
        let mut expected = before;
        let mut starts = Vec::new();
        for (at, &stream) in written.iter().enumerate() {
            // An object without a stream before each.
            let id = 2 * at + 5;
            starts.push((id, expected.len() as u64));
            expected.extend(b"null");
            objects.push(Object {
                id,
                before: b"null".to_vec(),
                placed: None,
                after: Vec::new(),
            });
            starts.push((id + 1, expected.len() as u64));
            let (placed, own, _) = &streams[stream];
            let head = vec![b'<'; 7 * at];
            expected.extend(&head);
            expected.extend(&data[stream]);
            expected.extend(b">");
            objects.push(Object {
                id: id + 1,
                before: head,
                placed: Some(*placed),
                after: [&own[..], b">"].concat(),
            });
        }
        let mut found = Vec::new();
        let pdf = blocks.finish(&objects, |id, at| found.push((id, at)));
        assert!(pdf == expected, "{lengths:?} {written:?}");
        found.reverse();
        assert_eq!(found, starts);
        length
    }

    #[test]
    fn streams_written_side_by_side_stand_one_after_another() {
        let block = BLOCK;
        placed(&[], &[]);
        placed(&[10], &[0]);
        placed(&[3 * block], &[0]);
        placed(
            &[3 * block + 1, 0, 5 * block, block - 1, 2 * block],
            &[0, 1, 2, 3, 4],
        );
        placed(
            &[3 * block + 1, 0, 5 * block, block - 1, 2 * block],
            &[4, 2, 3, 0],
        );
        placed(&[4 * block, 7 * block + 5, 6 * block], &[1]);
        placed(&[4 * block, 7 * block + 5], &[]);
        // The blocks of a stream that is dropped are filled with those of the others.
        let most = placed(&[9 * block, 6 * block, 9 * block, 5 * block + 9], &[3, 1]);
        assert_eq!(most, 4 + (6 + 5) * block);
    }
}
