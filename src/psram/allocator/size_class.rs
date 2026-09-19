//! Fixed payload-size classes for the PSRAM block allocator.

/// Fixed block payload sizes the allocator partitions its arena into.
///
/// Classes are deliberately fixed (not computed from arbitrary requested sizes) so the arena
/// layout is simple to reason about and lay out without external fragmentation between classes.
/// Pick the smallest class that fits a payload with [`SizeClass::fit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeClass {
    /// 32-byte payload.
    Class32,
    /// 64-byte payload.
    Class64,
    /// 128-byte payload.
    Class128,
    /// 256-byte payload.
    Class256,
    /// 512-byte payload.
    Class512,
    /// 1024-byte payload.
    Class1024,
}

impl SizeClass {
    /// All classes, ordered from largest to smallest.
    ///
    /// [`super::PsramArena::new`] lays classes out in this order so every smaller class starts at
    /// an offset that is already a multiple of its own size (every class size evenly divides
    /// every larger one), keeping every block correctly aligned without per-class padding.
    pub const ALL: [SizeClass; 6] = [
        SizeClass::Class1024,
        SizeClass::Class512,
        SizeClass::Class256,
        SizeClass::Class128,
        SizeClass::Class64,
        SizeClass::Class32,
    ];

    /// Number of payload bytes a block of this class holds.
    pub const fn payload_len(self) -> usize {
        match self {
            SizeClass::Class32 => 32,
            SizeClass::Class64 => 64,
            SizeClass::Class128 => 128,
            SizeClass::Class256 => 256,
            SizeClass::Class512 => 512,
            SizeClass::Class1024 => 1024,
        }
    }

    /// Smallest class whose payload holds at least `size` bytes, if any fits (the largest class
    /// is 1024 bytes).
    pub const fn fit(size: usize) -> Option<Self> {
        // `ALL` is largest-to-smallest; walk backwards to find the smallest class that still fits.
        let mut i = SizeClass::ALL.len();
        while i > 0 {
            i -= 1;
            let class = SizeClass::ALL[i];
            if class.payload_len() >= size {
                return Some(class);
            }
        }
        None
    }
}
