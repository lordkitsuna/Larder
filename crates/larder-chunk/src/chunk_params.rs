//! Chunk size bounds for content-defined chunking.

/// Minimum, average and maximum chunk sizes in bytes. Changing them changes
/// every chunk boundary, so stored data and the browser uploader must agree:
/// treat a change like a data-format change (D-004).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkParams {
    min_size: u32,
    avg_size: u32,
    max_size: u32,
}

/// Sizes outside what FastCDC supports, or not ordered `min <= avg <= max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "invalid chunk sizes min={min_size} avg={avg_size} max={max_size}: need \
     64 <= min <= 1 MiB, 256 <= avg <= 4 MiB, 1 KiB <= max <= 16 MiB, \
     min <= avg <= max, all even"
)]
pub struct InvalidChunkParams {
    min_size: u32,
    avg_size: u32,
    max_size: u32,
}

impl ChunkParams {
    /// Validates the sizes against FastCDC's limits.
    pub fn try_new(
        min_size: u32,
        avg_size: u32,
        max_size: u32,
    ) -> Result<Self, InvalidChunkParams> {
        use fastcdc::v2020::AVERAGE_MAX;
        use fastcdc::v2020::AVERAGE_MIN;
        use fastcdc::v2020::MAXIMUM_MAX;
        use fastcdc::v2020::MAXIMUM_MIN;
        use fastcdc::v2020::MINIMUM_MAX;
        use fastcdc::v2020::MINIMUM_MIN;

        let within = |value: u32, low: usize, high: usize| {
            (low..=high).contains(&(value as usize)) && value.is_multiple_of(2)
        };
        if within(min_size, MINIMUM_MIN, MINIMUM_MAX)
            && within(avg_size, AVERAGE_MIN, AVERAGE_MAX)
            && within(max_size, MAXIMUM_MIN, MAXIMUM_MAX)
            && min_size <= avg_size
            && avg_size <= max_size
        {
            Ok(Self {
                min_size,
                avg_size,
                max_size,
            })
        } else {
            Err(InvalidChunkParams {
                min_size,
                avg_size,
                max_size,
            })
        }
    }

    /// Smallest chunk, except for the last chunk of a file.
    pub fn min_size(&self) -> u32 {
        self.min_size
    }

    /// Target average chunk size.
    pub fn avg_size(&self) -> u32 {
        self.avg_size
    }

    /// Largest chunk.
    pub fn max_size(&self) -> u32 {
        self.max_size
    }
}

impl Default for ChunkParams {
    /// Larder's chunk sizes (D-004): 1 MiB / 4 MiB / 16 MiB.
    fn default() -> Self {
        Self {
            min_size: 1 << 20,
            avg_size: 4 << 20,
            max_size: 16 << 20,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_valid() {
        let default = ChunkParams::default();
        assert_eq!(
            ChunkParams::try_new(default.min_size(), default.avg_size(), default.max_size()),
            Ok(default)
        );
    }

    #[test]
    fn out_of_range_or_unordered_sizes_are_rejected() {
        for (min, avg, max) in [
            (32, 1024, 4096),
            (1 << 20, 8 << 20, 16 << 20),
            (1 << 20, 4 << 20, 32 << 20),
            (4096, 1024, 8192),
            (1025, 4096, 16384),
        ] {
            assert!(
                ChunkParams::try_new(min, avg, max).is_err(),
                "{min}/{avg}/{max} must be rejected"
            );
        }
    }
}
