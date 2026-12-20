//! The identity of a chunk: the BLAKE3 hash of its bytes.

use std::fmt;
use std::str::FromStr;

/// BLAKE3 hash of a chunk's plaintext. Written as 64 lowercase hex digits.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChunkId([u8; 32]);

impl ChunkId {
    /// The id of `data`.
    pub fn for_data(data: &[u8]) -> Self {
        Self(*blake3::hash(data).as_bytes())
    }

    /// Wraps raw hash bytes, e.g. read back from the database.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The raw hash bytes.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for ChunkId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for ChunkId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "ChunkId({self})")
    }
}

/// A string that is not 64 lowercase hex digits.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a chunk id is 64 lowercase hex digits, got {0:?}")]
pub struct ParseChunkIdError(String);

impl FromStr for ChunkId {
    type Err = ParseChunkIdError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = || ParseChunkIdError(text.to_owned());
        if text.len() != 64 {
            return Err(error());
        }
        let mut bytes = [0_u8; 32];
        let (pairs, _) = text.as_bytes().as_chunks::<2>();
        for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
            let high = hex_value(*high).ok_or_else(error)?;
            let low = hex_value(*low).ok_or_else(error)?;
            *byte = high << 4 | low;
        }
        Ok(Self(bytes))
    }
}

/// Value of one lowercase hex digit. Uppercase is rejected so that every id has
/// exactly one spelling (it is also a file name in the chunk store).
fn hex_value(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_of_empty_input_is_blake3_of_nothing() {
        assert_eq!(
            ChunkId::for_data(b"").to_string(),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
    }

    #[test]
    fn display_and_parse_round_trip() {
        let id = ChunkId::for_data(b"larder");
        let parsed: ChunkId = id.to_string().parse().unwrap();
        assert_eq!(parsed, id);
    }

    #[test]
    fn parse_rejects_bad_input() {
        let valid = ChunkId::for_data(b"x").to_string();
        for bad in [
            String::new(),
            valid[..63].to_owned(),
            format!("{valid}0"),
            valid.to_uppercase(),
            format!("g{}", &valid[1..]),
        ] {
            assert!(bad.parse::<ChunkId>().is_err(), "{bad:?} must not parse");
        }
    }
}
