//! Allocation-free codecs for typed storage values.

use heapless::String;

/// Failure while encoding or decoding a typed storage value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueError {
    /// The supplied output buffer cannot hold the encoded value.
    TooLarge,
    /// The stored bytes do not form a value of the requested type.
    Invalid,
}

/// Encodes a value into bounded bytes for [`super::KvStore`] or [`super::RecordTable`].
///
/// Implement this trait for application types with a stable, versioned binary representation.
/// Decoders must reject malformed input rather than silently accepting it.
pub trait StorageCodec: Sized {
    /// Maximum number of bytes produced by [`Self::encode`].
    const MAX_ENCODED_SIZE: usize;

    /// Encodes this value and returns the number of initialized output bytes.
    fn encode(&self, output: &mut [u8]) -> Result<usize, ValueError>;

    /// Decodes one complete value from bytes previously returned by [`Self::encode`].
    fn decode(input: &[u8]) -> Result<Self, ValueError>;
}

macro_rules! integer_codec {
    ($($type:ty),+ $(,)?) => {
        $(
            impl StorageCodec for $type {
                const MAX_ENCODED_SIZE: usize = core::mem::size_of::<Self>();

                fn encode(&self, output: &mut [u8]) -> Result<usize, ValueError> {
                    if output.len() < Self::MAX_ENCODED_SIZE {
                        return Err(ValueError::TooLarge);
                    }
                    output[..Self::MAX_ENCODED_SIZE].copy_from_slice(&self.to_le_bytes());
                    Ok(Self::MAX_ENCODED_SIZE)
                }

                fn decode(input: &[u8]) -> Result<Self, ValueError> {
                    if input.len() != Self::MAX_ENCODED_SIZE {
                        return Err(ValueError::Invalid);
                    }
                    Ok(Self::from_le_bytes(input.try_into().map_err(|_| ValueError::Invalid)?))
                }
            }
        )+
    };
}

integer_codec!(u8, u16, u32, u64, i8, i16, i32, i64);

impl StorageCodec for bool {
    const MAX_ENCODED_SIZE: usize = 1;

    fn encode(&self, output: &mut [u8]) -> Result<usize, ValueError> {
        let Some(slot) = output.first_mut() else {
            return Err(ValueError::TooLarge);
        };
        *slot = u8::from(*self);
        Ok(1)
    }

    fn decode(input: &[u8]) -> Result<Self, ValueError> {
        match input {
            [0] => Ok(false),
            [1] => Ok(true),
            _ => Err(ValueError::Invalid),
        }
    }
}

impl<const N: usize> StorageCodec for String<N> {
    const MAX_ENCODED_SIZE: usize = N;

    fn encode(&self, output: &mut [u8]) -> Result<usize, ValueError> {
        if output.len() < self.len() {
            return Err(ValueError::TooLarge);
        }
        output[..self.len()].copy_from_slice(self.as_bytes());
        Ok(self.len())
    }

    fn decode(input: &[u8]) -> Result<Self, ValueError> {
        let input = core::str::from_utf8(input).map_err(|_| ValueError::Invalid)?;
        let mut output = String::new();
        output.push_str(input).map_err(|_| ValueError::TooLarge)?;
        Ok(output)
    }
}
