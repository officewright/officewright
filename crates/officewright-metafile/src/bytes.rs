//! Little-endian numbers of a record.

/// Reads the numbers of `data` one after another. Past the end it gives `None`, and the
/// record that asked is skipped as damaged.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fields<'a> {
    data: &'a [u8],
}

impl<'a> Fields<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    pub(crate) fn left(&self) -> usize {
        self.data.len()
    }

    pub(crate) fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.data.split_at_checked(count)?;
        self.data = rest;
        Some(head)
    }

    /// The next `N` bytes, zeros for those past the end.
    pub(crate) fn padded<const N: usize>(&mut self) -> [u8; N] {
        let mut all = [0; N];
        let given = self.take(self.left().min(N)).unwrap_or_default();
        for (byte, &given) in all.iter_mut().zip(given) {
            *byte = given;
        }
        all
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.data.split_first_chunk::<N>()?;
        self.data = rest;
        Some(*head)
    }

    pub(crate) fn u8(&mut self) -> Option<u8> {
        self.array().map(u8::from_le_bytes)
    }

    pub(crate) fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub(crate) fn i16(&mut self) -> Option<i16> {
        self.array().map(i16::from_le_bytes)
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub(crate) fn i32(&mut self) -> Option<i32> {
        self.array().map(i32::from_le_bytes)
    }

    /// A finite number.
    pub(crate) fn f32(&mut self) -> Option<f64> {
        let value = f64::from(self.array().map(f32::from_le_bytes)?);
        value.is_finite().then_some(value)
    }

    /// A signed number of 32 or, when `short`, of 16 bits.
    pub(crate) fn coordinate(&mut self, short: bool) -> Option<f64> {
        if short {
            self.i16().map(f64::from)
        } else {
            self.i32().map(f64::from)
        }
    }
}
