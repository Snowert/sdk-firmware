//! Fixed-capacity asset-pack index loading.

use heapless::Vec;

use super::{AssetError, AssetId, AssetStorage, AssetTableEntry, ImageFormat, Residency};

const HEADER_SIZE: usize = 8;
const ENTRY_SIZE: usize = 16;
const MAGIC: [u8; 4] = *b"AIMG";
const VERSION: u16 = 1;

/// Metadata index for an asset pack with at most `MAX_ASSETS` entries.
pub struct AssetIndex<const MAX_ASSETS: usize> {
    entries: Vec<AssetTableEntry, MAX_ASSETS>,
}

impl<const MAX_ASSETS: usize> AssetIndex<MAX_ASSETS> {
    /// Reads only the pack header and table from storage, never the source image bytes.
    pub fn load(storage: &mut impl AssetStorage) -> Result<Self, AssetError> {
        let mut header = [0_u8; HEADER_SIZE];
        storage.read_into(0, &mut header)?;
        if header[..4] != MAGIC
            || u16::from_le_bytes(header[4..6].try_into().expect("header version")) != VERSION
        {
            return Err(AssetError::Corrupted);
        }
        let count = u16::from_le_bytes(header[6..8].try_into().expect("entry count")) as usize;
        if count > MAX_ASSETS
            || HEADER_SIZE
                .checked_add(count.saturating_mul(ENTRY_SIZE))
                .is_none_or(|end| end > storage.capacity())
        {
            return Err(AssetError::IndexFull);
        }

        let data_start = HEADER_SIZE + count * ENTRY_SIZE;
        let mut entries = Vec::new();
        for index in 0..count {
            let mut bytes = [0_u8; ENTRY_SIZE];
            storage.read_into((HEADER_SIZE + index * ENTRY_SIZE) as u32, &mut bytes)?;
            let entry = parse_entry(&bytes)?;
            let end = entry
                .offset
                .checked_add(entry.length)
                .ok_or(AssetError::Corrupted)? as usize;
            if (entry.offset as usize) < data_start
                || end > storage.capacity()
                || entries
                    .iter()
                    .any(|known: &AssetTableEntry| known.id == entry.id)
            {
                return Err(AssetError::Corrupted);
            }
            entries.push(entry).map_err(|_| AssetError::IndexFull)?;
        }
        Ok(Self { entries })
    }

    /// Returns the metadata for `id`.
    pub fn find(&self, id: AssetId) -> Option<&AssetTableEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Returns all indexed metadata in pack order.
    pub fn entries(&self) -> &[AssetTableEntry] {
        &self.entries
    }

    /// Reads one source asset into a caller-provided buffer, typically allocated in PSRAM.
    pub fn read_asset(
        &self,
        storage: &mut impl AssetStorage,
        id: AssetId,
        destination: &mut [u8],
    ) -> Result<AssetTableEntry, AssetError> {
        let entry = *self.find(id).ok_or(AssetError::NotFound(id))?;
        if destination.len() < entry.length as usize {
            return Err(AssetError::BufferTooSmall);
        }
        storage.read_into(entry.offset, &mut destination[..entry.length as usize])?;
        Ok(entry)
    }
}

fn parse_entry(bytes: &[u8; ENTRY_SIZE]) -> Result<AssetTableEntry, AssetError> {
    let format = ImageFormat::try_from(bytes[12])?;
    let residency = match bytes[13] & 1 {
        0 => Residency::Transient,
        _ => Residency::Resident,
    };
    Ok(AssetTableEntry {
        id: AssetId(u32::from_le_bytes(
            bytes[0..4].try_into().expect("asset id"),
        )),
        offset: u32::from_le_bytes(bytes[4..8].try_into().expect("asset offset")),
        length: u32::from_le_bytes(bytes[8..12].try_into().expect("asset length")),
        format,
        residency,
    })
}
