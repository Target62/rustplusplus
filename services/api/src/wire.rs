//! Strings stored in `TEXT` columns that mirror `csl-contracts` enums (`clips.review_status`,
//! `clips.sha256_verified`, `user_roles.role`). T2.15 (code review m-11): the serde names of
//! the contract types are the single source of truth; before, `admin.rs` and `auth/mod.rs`
//! kept hand-written copies of each mapping. The tests below pin the database vocabulary (the
//! `CHECK` constraints of the migrations) against the contract types.

use serde::Serialize;
use serde::de::DeserializeOwned;

/// The wire (and database) name of a unit-variant contract enum.
pub fn as_wire<T: Serialize>(v: &T) -> String {
    match serde_json::to_value(v) {
        Ok(serde_json::Value::String(s)) => s,
        // INVARIANT: only called with the fieldless `rename_all = "snake_case"` enums of
        // csl-contracts listed in the tests below, which always serialize to a JSON string.
        other => unreachable!("not a unit-variant enum: {other:?}"),
    }
}

/// Parse a wire (database) name; `None` when this build does not know it.
pub fn from_wire<T: DeserializeOwned>(s: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(s.to_owned())).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use csl_contracts::api::{ReviewStatus, Role, Sha256Verification};

    /// The values the migrations' `CHECK` constraints allow.
    #[test]
    fn database_vocabulary_matches_the_contract_types() {
        let review = [
            (ReviewStatus::Pending, "pending"),
            (ReviewStatus::Approved, "approved"),
            (ReviewStatus::Rejected, "rejected"),
            (ReviewStatus::NeedsEdit, "needs_edit"),
        ];
        for (v, s) in review {
            assert_eq!(as_wire(&v), s);
            assert_eq!(from_wire::<ReviewStatus>(s), Some(v));
        }
        let roles = [
            (Role::Player, "player"),
            (Role::Editor, "editor"),
            (Role::Admin, "admin"),
        ];
        for (v, s) in roles {
            assert_eq!(as_wire(&v), s);
            assert_eq!(from_wire::<Role>(s), Some(v));
        }
        let sha = [
            (Sha256Verification::Pending, "pending"),
            (Sha256Verification::Verified, "verified"),
            (Sha256Verification::Mismatch, "mismatch"),
            (Sha256Verification::Error, "error"),
        ];
        for (v, s) in sha {
            assert_eq!(as_wire(&v), s);
            assert_eq!(from_wire::<Sha256Verification>(s), Some(v));
        }
        // Unknown strings: `None`, or the forward-compatible variant where the type has one.
        assert_eq!(from_wire::<ReviewStatus>("later"), None);
        assert_eq!(from_wire::<Role>("owner"), None);
        assert_eq!(
            from_wire::<Sha256Verification>("later"),
            Some(Sha256Verification::Unknown)
        );
    }
}
