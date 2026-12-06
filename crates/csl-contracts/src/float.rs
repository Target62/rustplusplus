//! Wire policy for floating point fields (ADR-0011, finding C-2).
//!
//! JSON cannot represent NaN or ±infinity: `serde_json` writes them as `null`, which then fails
//! to deserialize into `f32`, so one bad sample (e.g. `fps_actual = 0/0`) used to poison a
//! whole frame. JavaScript's `JSON.stringify(NaN)` also produces `null`.
//!
//! Policy — **"finite or fallback"**, applied to every `f32` on the wire:
//! * **Writers sanitize**: a non-finite value is written as the field's fallback
//!   ([`finite`]: `0.0`; [`finite_db`]: [`DB_FLOOR`]) — never as `null`. For optional fields
//!   ([`opt_finite`]) a non-finite value is written as `null` (= "unknown").
//! * **Readers are tolerant**: `null` is read as the same fallback (`None` for optional
//!   fields). Numbers are read as-is; a finite value that does not fit `f32` saturates to the
//!   fallback rather than to infinity.
//!
//! Fields: `VideoInfo.fps`, `RecorderStatus.fps_actual`, `Highlight.score`,
//! `HighlightKind::LongShot.distance_m`, `PlayerDowned/PlayerKilled.distance_m` (optional),
//! `AudioSourceSettings.volume`, `ClipSettings.min_score`, `ClipQuery.min_score` (optional),
//! `AudioSourceStatus.{level_db, peak_db}` (decibel), `AudioSourceStatus.drift_ppm`.
//!
//! Range checks are separate (`validate()` methods): this module only guarantees that every
//! frame a peer writes can be read back.

use serde::{Deserialize, Deserializer, Serializer};

/// Fallback / lower bound for decibel (dBFS) levels: digital silence is reported as this value
/// instead of `-inf`.
pub const DB_FLOOR: f32 = -120.0;

fn sanitize(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

fn read<'de, D: Deserializer<'de>>(d: D, fallback: f32) -> Result<f32, D::Error> {
    Ok(Option::<f32>::deserialize(d)?.map_or(fallback, |v| sanitize(v, fallback)))
}

/// `f32` that is never non-finite on the wire; fallback `0.0`.
/// Use with `#[serde(with = "crate::float::finite")]`.
pub mod finite {
    use super::*;

    pub fn serialize<S: Serializer>(v: &f32, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_f32(sanitize(*v, 0.0))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        read(d, 0.0)
    }
}

/// Decibel `f32`; non-finite (e.g. `-inf` for silence) and `null` become [`DB_FLOOR`].
pub mod finite_db {
    use super::*;

    pub fn serialize<S: Serializer>(v: &f32, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_f32(sanitize(*v, DB_FLOOR).max(DB_FLOOR))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        Ok(read(d, DB_FLOOR)?.max(DB_FLOOR))
    }
}

/// `Option<f32>`; a non-finite `Some` is written as `null` and read back as `None`.
/// Use with `#[serde(default, with = "crate::float::opt_finite")]`.
pub mod opt_finite {
    use super::*;

    pub fn serialize<S: Serializer>(v: &Option<f32>, s: S) -> Result<S::Ok, S::Error> {
        match v.filter(|x| x.is_finite()) {
            Some(x) => s.serialize_some(&x),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        Ok(Option::<f32>::deserialize(d)?.filter(|x| x.is_finite()))
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct T {
        #[serde(with = "super::finite")]
        a: f32,
        #[serde(with = "super::finite_db")]
        db: f32,
        #[serde(default, with = "super::opt_finite")]
        o: Option<f32>,
    }

    #[test]
    fn non_finite_values_are_sanitized_and_null_is_tolerated() {
        for (a, db, o) in [
            (f32::NAN, f32::NEG_INFINITY, Some(f32::INFINITY)),
            (f32::INFINITY, f32::NAN, Some(f32::NAN)),
        ] {
            let json = serde_json::to_string(&T { a, db, o }).unwrap();
            assert_eq!(json, r#"{"a":0.0,"db":-120.0,"o":null}"#);
            let back: T = serde_json::from_str(&json).unwrap();
            assert_eq!(
                back,
                T {
                    a: 0.0,
                    db: -120.0,
                    o: None
                }
            );
        }
        let t: T = serde_json::from_str(r#"{"a":null,"db":null}"#).unwrap();
        assert_eq!(
            t,
            T {
                a: 0.0,
                db: -120.0,
                o: None
            }
        );
        let t: T = serde_json::from_str(r#"{"a":1e300,"db":-500,"o":2.5}"#).unwrap();
        assert_eq!(
            t,
            T {
                a: 0.0,
                db: -120.0,
                o: Some(2.5)
            }
        );
        // Finite values are untouched and keep the shortest representation.
        assert_eq!(
            serde_json::to_string(&T {
                a: 143.856,
                db: -6.5,
                o: Some(42.5)
            })
            .unwrap(),
            r#"{"a":143.856,"db":-6.5,"o":42.5}"#
        );
    }
}
