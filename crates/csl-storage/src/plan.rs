//! Multipart part-size planning and presign TTL policy.
//!
//! R2 constraints: every part except the last must have the same size, parts are 5 MiB..5 GiB
//! (the last may be smaller), at most 10,000 parts.

use std::time::Duration;

use crate::StorageError;

pub const MIB: u64 = 1024 * 1024;
pub const MIN_PART_SIZE: u64 = 5 * MIB;
pub const MAX_PART_SIZE: u64 = 5 * 1024 * MIB;
pub const MAX_PARTS: u32 = 10_000;
/// Preferred part size: small enough for cheap retries/resume, large enough to keep request
/// counts (Class A operations) low. A 150 MB clip needs 18 parts.
pub const DEFAULT_PART_SIZE: u64 = 8 * MIB;

/// Max TTL of presigned part-upload URLs (SECURITY.md: <= 15 min).
pub const MAX_PART_URL_TTL: Duration = Duration::from_secs(15 * 60);
/// Max TTL of presigned GET URLs (<= 10 min).
pub const MAX_GET_URL_TTL: Duration = Duration::from_secs(10 * 60);
const MIN_URL_TTL: Duration = Duration::from_secs(1);

/// Clamp a requested part-upload TTL to policy.
pub fn clamp_part_ttl(ttl: Duration) -> Duration {
    ttl.clamp(MIN_URL_TTL, MAX_PART_URL_TTL)
}

/// Clamp a requested download TTL to policy.
pub fn clamp_get_ttl(ttl: Duration) -> Duration {
    ttl.clamp(MIN_URL_TTL, MAX_GET_URL_TTL)
}

/// Result of [`plan_parts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartPlan {
    /// Size of every part except the last.
    pub part_size: u64,
    pub part_count: u32,
    pub total_size: u64,
}

impl PartPlan {
    /// Byte range `[start, end)` of 1-based `part_number`.
    pub fn range(&self, part_number: u32) -> Option<(u64, u64)> {
        if part_number == 0 || part_number > self.part_count {
            return None;
        }
        let start = u64::from(part_number - 1) * self.part_size;
        Some((start, (start + self.part_size).min(self.total_size)))
    }
}

/// Plan the parts for an object of `size_bytes`, starting from [`DEFAULT_PART_SIZE`] and growing
/// (in whole MiB) when needed to stay within [`MAX_PARTS`].
pub fn plan_parts(size_bytes: u64) -> Result<PartPlan, StorageError> {
    plan_parts_with(size_bytes, DEFAULT_PART_SIZE)
}

/// Like [`plan_parts`] with a caller-chosen preferred part size (clamped to R2 limits).
pub fn plan_parts_with(
    size_bytes: u64,
    preferred_part_size: u64,
) -> Result<PartPlan, StorageError> {
    if size_bytes == 0 {
        return Err(StorageError::InvalidRequest("empty upload".into()));
    }
    let mut part_size = preferred_part_size.clamp(MIN_PART_SIZE, MAX_PART_SIZE);
    let min_for_count = size_bytes.div_ceil(u64::from(MAX_PARTS));
    if min_for_count > part_size {
        part_size = min_for_count.div_ceil(MIB) * MIB;
    }
    if part_size > MAX_PART_SIZE {
        return Err(StorageError::InvalidRequest(format!(
            "object of {size_bytes} bytes exceeds the multipart limit"
        )));
    }
    let count = size_bytes.div_ceil(part_size);
    let part_count = u32::try_from(count)
        .map_err(|_| StorageError::InvalidRequest("part count overflow".into()))?;
    debug_assert!(part_count <= MAX_PARTS);
    Ok(PartPlan {
        part_size,
        part_count,
        total_size: size_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_object_single_part() {
        let p = plan_parts(1).unwrap();
        assert_eq!((p.part_count, p.part_size), (1, DEFAULT_PART_SIZE));
        assert_eq!(p.range(1), Some((0, 1)));
        assert_eq!(p.range(2), None);
        assert_eq!(p.range(0), None);
    }

    #[test]
    fn typical_clip() {
        let p = plan_parts(150 * 1_000_000).unwrap();
        assert_eq!(p.part_size, 8 * MIB);
        assert_eq!(p.part_count, 18); // 150e6 / 8 MiB = 17.88
        let (s, e) = p.range(18).unwrap();
        assert_eq!(e, 150_000_000);
        assert!(e - s <= p.part_size);
    }

    #[test]
    fn exact_multiple_has_full_last_part() {
        let p = plan_parts(4 * DEFAULT_PART_SIZE).unwrap();
        assert_eq!(p.part_count, 4);
        assert_eq!(
            p.range(4),
            Some((3 * DEFAULT_PART_SIZE, 4 * DEFAULT_PART_SIZE))
        );
    }

    #[test]
    fn huge_object_grows_part_size() {
        let size = 2 * 1024 * 1024 * MIB; // 2 TiB
        let p = plan_parts(size).unwrap();
        assert!(p.part_count <= MAX_PARTS);
        assert!(p.part_size >= MIN_PART_SIZE && p.part_size <= MAX_PART_SIZE);
        assert_eq!(p.part_size % MIB, 0);
        assert!(u64::from(p.part_count) * p.part_size >= size);
    }

    #[test]
    fn invariants_hold_across_sizes() {
        for size in [
            1,
            5 * MIB - 1,
            5 * MIB,
            5 * MIB + 1,
            79_999 * MIB,
            80_000 * MIB + 1,
            1 << 40,
        ] {
            let p = plan_parts(size).unwrap();
            assert!((1..=MAX_PARTS).contains(&p.part_count), "{size}");
            assert!(p.part_size >= MIN_PART_SIZE);
            let (last_s, last_e) = p.range(p.part_count).unwrap();
            assert_eq!(last_e, size);
            assert!(last_e > last_s);
            assert!(last_e - last_s <= p.part_size);
            // all-but-last are exactly part_size
            assert_eq!(last_s, u64::from(p.part_count - 1) * p.part_size);
        }
    }

    #[test]
    fn rejects_empty_and_too_large() {
        assert!(plan_parts(0).is_err());
        assert!(plan_parts(u64::MAX).is_err());
    }

    #[test]
    fn preferred_size_is_clamped() {
        assert_eq!(
            plan_parts_with(100 * MIB, MIB).unwrap().part_size,
            MIN_PART_SIZE
        );
    }

    #[test]
    fn ttl_clamps() {
        assert_eq!(clamp_part_ttl(Duration::from_secs(3600)), MAX_PART_URL_TTL);
        assert_eq!(clamp_get_ttl(Duration::from_secs(3600)), MAX_GET_URL_TTL);
        assert_eq!(clamp_get_ttl(Duration::ZERO), Duration::from_secs(1));
        assert_eq!(
            clamp_part_ttl(Duration::from_secs(60)),
            Duration::from_secs(60)
        );
    }
}
