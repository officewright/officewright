/// Bounds on what reading a metafile may consume.
///
/// ```
/// use officewright_metafile::Limits;
///
/// let limits = Limits::new().with_max_segments(10_000);
/// assert_eq!(limits.max_segments(), 10_000);
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    segments: usize,
    saved_states: usize,
}

impl Limits {
    /// The default limits: 2,097,152 segments of paths and characters of text together and
    /// 1,024 saved states.
    pub const fn new() -> Self {
        Self {
            segments: 1 << 21,
            saved_states: 1024,
        }
    }

    /// The most segments the paths of all steps may have together, clips included. A clip
    /// counts each time it is set, and each character of a text counts as a segment.
    pub const fn max_segments(&self) -> usize {
        self.segments
    }

    /// Sets [`max_segments`](Self::max_segments).
    #[must_use]
    pub const fn with_max_segments(mut self, value: usize) -> Self {
        self.segments = value;
        self
    }

    /// The most drawing states a picture may save without restoring them.
    pub const fn max_saved_states(&self) -> usize {
        self.saved_states
    }

    /// Sets [`max_saved_states`](Self::max_saved_states).
    #[must_use]
    pub const fn with_max_saved_states(mut self, value: usize) -> Self {
        self.saved_states = value;
        self
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new()
    }
}
