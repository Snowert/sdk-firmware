//! Stable asset-pack metadata types.

use crate::storage::PartitionError;

/// Stable numeric identifier assigned by the asset-pack build tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct AssetId(pub u32);

/// Source encoding stored in an asset pack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ImageFormat {
    /// GIF source bytes, decoded by an application-selected GIF decoder.
    Gif = 1,
    /// One-bit BMP source bytes.
    Bmp1Bit = 2,
    /// MSB-first packed monochrome rows, with no container header.
    RawMono = 3,
}

impl TryFrom<u8> for ImageFormat {
    type Error = AssetError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Gif),
            2 => Ok(Self::Bmp1Bit),
            3 => Ok(Self::RawMono),
            _ => Err(AssetError::Corrupted),
        }
    }
}

/// Retention policy recorded in the asset pack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Residency {
    /// Read and decode every time the application requests this asset.
    Transient,
    /// The application may retain its decoded result in a caller-owned PSRAM buffer.
    Resident,
}

/// One parsed asset-table entry. Offsets are relative to the asset partition start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetTableEntry {
    /// Stable asset identifier.
    pub id: AssetId,
    /// Byte offset of the source asset relative to the asset partition start.
    pub offset: u32,
    /// Source asset length in bytes.
    pub length: u32,
    /// Source encoding.
    pub format: ImageFormat,
    /// Requested retention policy.
    pub residency: Residency,
}

/// Failure while loading, locating, reading, or rendering an asset.
#[derive(Debug)]
pub enum AssetError {
    /// No asset table entry exists for this identifier.
    NotFound(AssetId),
    /// Asset-pack metadata or source geometry is malformed.
    Corrupted,
    /// The fixed-capacity asset index cannot hold every table entry.
    IndexFull,
    /// A caller-provided destination buffer is too small.
    BufferTooSmall,
    /// The backing asset partition returned an I/O or protection error.
    Storage(PartitionError),
}

impl From<PartitionError> for AssetError {
    fn from(error: PartitionError) -> Self {
        Self::Storage(error)
    }
}
