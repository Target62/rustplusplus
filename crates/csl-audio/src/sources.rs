//! [`SourceSet`]: which capture sources an encoded frame carries (ADR-0013 amendment, SEC-201).
//!
//! Every [`crate::EncodedAudioFrame`] is stamped with the set of sources mixed into it, so a
//! clip cut from the replay buffer can say truthfully whether its Mix track carries voice —
//! even when "voice in the mix" was toggled live inside the buffered window. The set is a
//! one-byte bit mask: stamping it costs nothing on the hot path (no allocation).

use csl_contracts::clip::AudioRole;

/// A set of capture sources (Game, Voice, Microphone). `Mix` is never a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct SourceSet(u8);

impl SourceSet {
    pub const EMPTY: SourceSet = SourceSet(0);

    const fn bit(role: AudioRole) -> u8 {
        match role {
            AudioRole::Game => 1,
            AudioRole::Voice => 2,
            AudioRole::Microphone => 4,
            AudioRole::Mix => 0,
        }
    }

    /// The set holding just `role` (empty for `Mix`).
    pub const fn only(role: AudioRole) -> Self {
        SourceSet(Self::bit(role))
    }

    pub const fn from_bits(bits: u8) -> Self {
        SourceSet(bits & 0b111)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub fn insert(&mut self, role: AudioRole) {
        self.0 |= Self::bit(role);
    }

    #[must_use]
    pub const fn union(self, other: SourceSet) -> Self {
        SourceSet(self.0 | other.0)
    }

    pub const fn contains(self, role: AudioRole) -> bool {
        let b = Self::bit(role);
        b != 0 && self.0 & b != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Voice or Microphone is a member.
    pub const fn contains_private(self) -> bool {
        self.contains(AudioRole::Voice) || self.contains(AudioRole::Microphone)
    }

    /// Members in canonical order (game, voice, microphone).
    pub fn roles(self) -> impl Iterator<Item = AudioRole> {
        AudioRole::SOURCES
            .into_iter()
            .filter(move |r| self.contains(*r))
    }

    /// Members as the contract list (`AudioTrackInfo.sources`).
    pub fn to_vec(self) -> Vec<AudioRole> {
        self.roles().collect()
    }
}

impl FromIterator<AudioRole> for SourceSet {
    fn from_iter<I: IntoIterator<Item = AudioRole>>(iter: I) -> Self {
        let mut s = SourceSet::EMPTY;
        for r in iter {
            s.insert(r);
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_operations() {
        let mut s = SourceSet::only(AudioRole::Game);
        assert!(s.contains(AudioRole::Game) && !s.contains_private());
        assert!(!s.contains(AudioRole::Mix));
        s.insert(AudioRole::Microphone);
        s.insert(AudioRole::Mix);
        assert!(s.contains_private());
        assert_eq!(s.to_vec(), [AudioRole::Game, AudioRole::Microphone]);
        assert_eq!(SourceSet::only(AudioRole::Mix), SourceSet::EMPTY);
        let v: SourceSet = [AudioRole::Voice, AudioRole::Game].into_iter().collect();
        assert_eq!(v.union(s).to_vec(), AudioRole::SOURCES);
        assert_eq!(SourceSet::from_bits(0xFF).bits(), 0b111);
        assert!(SourceSet::default().is_empty());
    }
}
