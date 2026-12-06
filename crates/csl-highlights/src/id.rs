//! Deterministic identifiers. The engine never reads the system clock or an RNG, so ids are
//! derived from the inputs: a UUIDv7 whose timestamp is the highlight's first moment and
//! whose remaining bits are a 128-bit FNV-1a hash of (server, match, player, first event).

use csl_contracts::ids::{EventId, HighlightId, ServerId, SteamId};
use uuid::Builder;

const FNV_OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
const FNV_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

fn fnv1a128(parts: &[&[u8]]) -> u128 {
    let mut h = FNV_OFFSET;
    for p in parts {
        for &b in *p {
            h ^= u128::from(b);
            h = h.wrapping_mul(FNV_PRIME);
        }
        // Field separator so ("ab","c") != ("a","bc").
        h ^= 0xff;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

pub(crate) fn highlight_id(
    server: ServerId,
    match_key: &str,
    player: SteamId,
    first_event: EventId,
    at_ms: i64,
) -> HighlightId {
    let h = fnv1a128(&[
        server.0.as_bytes(),
        match_key.as_bytes(),
        &player.0.to_le_bytes(),
        first_event.0.as_bytes(),
    ]);
    let bytes = h.to_le_bytes();
    let mut rand = [0u8; 10];
    rand.copy_from_slice(&bytes[..10]);
    let millis = u64::try_from(at_ms.max(0)).unwrap_or(0);
    HighlightId(Builder::from_unix_timestamp_millis(millis, &rand).into_uuid())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn ids_are_deterministic_and_v7() {
        let s = ServerId(Uuid::from_u128(1));
        let e = EventId(Uuid::from_u128(2));
        let a = highlight_id(s, "m", SteamId(7), e, 1_700_000_000_000);
        let b = highlight_id(s, "m", SteamId(7), e, 1_700_000_000_000);
        assert_eq!(a, b);
        assert_eq!(a.0.get_version_num(), 7);
        assert_ne!(a, highlight_id(s, "m", SteamId(8), e, 1_700_000_000_000));
        assert_ne!(a, highlight_id(s, "m2", SteamId(7), e, 1_700_000_000_000));
        // Time ordered by first moment.
        assert!(a < highlight_id(s, "m", SteamId(7), e, 1_700_000_001_000));
    }
}
