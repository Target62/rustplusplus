//! Clip metadata shared by recorder, desktop library, backend and admin dashboard.

use crate::highlight::Highlight;
use crate::ids::{ClipId, MatchId, TournamentId, UserId};
use crate::telemetry::{Region, TeamFormat};
use crate::time::UnixMillis;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioCodec {
    Aac,
    Opus,
}

/// Role of an audio track inside a clip. Track 0 is always `Mix` when present so that
/// ordinary players play sensible audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioRole {
    Mix,
    Game,
    /// Voice chat application (Discord).
    Voice,
    Microphone,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoInfo {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    /// Nominal frame rate (frames per second). Never non-finite on the wire
    /// ([`crate::float`]).
    #[serde(with = "crate::float::finite")]
    pub fps: f32,
    pub bitrate_kbps: u32,
    /// e.g. "NVIDIA NVENC H.264 (Media Foundation)".
    #[serde(default)]
    pub encoder: Option<String>,
}

impl AudioRole {
    /// Capture sources, in canonical order (every role except `Mix`).
    pub const SOURCES: [AudioRole; 3] = [AudioRole::Game, AudioRole::Voice, AudioRole::Microphone];

    /// Privacy-sensitive sources (voice chat, microphone) that never leave the PC without
    /// consent (ADR-0013).
    pub fn is_private(self) -> bool {
        matches!(self, AudioRole::Voice | AudioRole::Microphone)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioTrackInfo {
    pub index: u32,
    pub role: AudioRole,
    pub codec: AudioCodec,
    pub sample_rate: u32,
    pub channels: u16,
    pub bitrate_kbps: u32,
    /// Capture sources whose audio this track carries (ADR-0013 amendment, SEC-201): for the
    /// Mix track e.g. `["game"]` or `["game","voice","microphone"]` when "voice in the mix" was
    /// on at any time during the clip; for a separate track its own role. Deduplicated, in
    /// canonical order (game, voice, microphone).
    ///
    /// **Absent (`None`) means unknown** — written by a recorder that predates this field —
    /// and must be treated as "may contain every source" (fail closed): see
    /// [`AudioTrackInfo::may_contain`]. Never infer "no voice" from a missing field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "sources_serde::deserialize"
    )]
    pub sources: Option<Vec<AudioRole>>,
}

impl AudioTrackInfo {
    /// Whether this track may carry audio of `source` (a capture role; `Mix` is never a
    /// source). Fail closed: a track without [`AudioTrackInfo::sources`] is assumed to carry
    /// its own role and, for the Mix track, every source. A track always may carry its own
    /// role, whatever `sources` says (SEC-313): a `voice` or `microphone` track declared
    /// `sources: ["game"]` is still private.
    pub fn may_contain(&self, source: AudioRole) -> bool {
        if self.role == source {
            return true;
        }
        match &self.sources {
            Some(list) => list.contains(&source),
            None => self.role == AudioRole::Mix,
        }
    }

    /// Whether this track may carry Voice or Microphone audio (ADR-0013). `true` for a Mix
    /// track of unknown content.
    pub fn may_contain_private_audio(&self) -> bool {
        self.may_contain(AudioRole::Voice) || self.may_contain(AudioRole::Microphone)
    }
}

/// Whether any of `tracks` may carry Voice/Microphone audio (fail closed, see
/// [`AudioTrackInfo::may_contain_private_audio`]). Upload gates (ADR-0013) must use this — not
/// the track roles alone — because voice can be mixed into the Mix track.
pub fn tracks_may_contain_private_audio(tracks: &[AudioTrackInfo]) -> bool {
    tracks.iter().any(AudioTrackInfo::may_contain_private_audio)
}

/// Canonicalise a source list: deduplicated, `Mix` removed, canonical order.
pub fn canonical_sources(list: &[AudioRole]) -> Vec<AudioRole> {
    AudioRole::SOURCES
        .into_iter()
        .filter(|r| list.contains(r))
        .collect()
}

mod sources_serde {
    use super::{AudioRole, canonical_sources};
    use serde::{Deserialize, Deserializer};

    /// Readers canonicalise (dedupe, canonical order) so a hostile list cannot grow beyond
    /// three entries once parsed. A list naming `mix` (never a source) is malformed and read
    /// as unknown (`None`, fail closed) rather than as "no sources".
    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Vec<AudioRole>>, D::Error> {
        Ok(Option::<Vec<AudioRole>>::deserialize(d)?
            .filter(|v| !v.contains(&AudioRole::Mix))
            .map(|v| canonical_sources(&v)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(role: AudioRole, sources: Option<Vec<AudioRole>>) -> AudioTrackInfo {
        AudioTrackInfo {
            index: 0,
            role,
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 160,
            sources,
        }
    }

    const MIX_NO_SOURCES: &str = r#"{"index":0,"role":"mix","codec":"aac","sample_rate":48000,"channels":2,"bitrate_kbps":160"#;

    #[test]
    fn sources_absent_means_mix_may_contain_voice() {
        // An older recorder's ClipSaved/ClipMetadata track: no `sources` field.
        let old: AudioTrackInfo = serde_json::from_str(&format!("{MIX_NO_SOURCES}}}")).unwrap();
        assert_eq!(old.sources, None);
        assert!(old.may_contain_private_audio());
        assert!(old.may_contain(AudioRole::Voice) && old.may_contain(AudioRole::Microphone));
        // Without the field a separate track carries its own role only.
        let game = track(AudioRole::Game, None);
        assert!(!game.may_contain_private_audio());
        assert!(track(AudioRole::Voice, None).may_contain_private_audio());
        assert!(tracks_may_contain_private_audio(&[game.clone(), old]));
        assert!(!tracks_may_contain_private_audio(&[game]));
    }

    #[test]
    fn sources_known_and_canonicalised() {
        let mix = track(AudioRole::Mix, Some(vec![AudioRole::Game]));
        assert!(!mix.may_contain_private_audio());
        let json = serde_json::to_string(&mix).unwrap();
        assert!(json.ends_with(r#","sources":["game"]}"#), "{json}");
        let voice_mix: AudioTrackInfo = serde_json::from_str(&format!(
            r#"{MIX_NO_SOURCES},"sources":["microphone","game","game","voice","microphone"]}}"#
        ))
        .unwrap();
        assert_eq!(
            voice_mix.sources.as_deref(),
            Some(&[AudioRole::Game, AudioRole::Voice, AudioRole::Microphone][..])
        );
        assert!(voice_mix.may_contain_private_audio());
        // A silent Mix (nothing captured) is known-empty, not unknown.
        assert!(!track(AudioRole::Mix, Some(vec![])).may_contain_private_audio());
        // `mix` is never a source: malformed → unknown → fail closed.
        let bad: AudioTrackInfo =
            serde_json::from_str(&format!(r#"{MIX_NO_SOURCES},"sources":["game","mix"]}}"#))
                .unwrap();
        assert_eq!(bad.sources, None);
        assert!(bad.may_contain_private_audio());
        // SEC-313: a private role is private whatever its `sources` claim.
        for role in [AudioRole::Voice, AudioRole::Microphone] {
            for sources in [Some(vec![AudioRole::Game]), Some(vec![]), None] {
                let t = track(role, sources.clone());
                assert!(t.may_contain(role), "{role:?} {sources:?}");
                assert!(t.may_contain_private_audio(), "{role:?} {sources:?}");
                assert!(tracks_may_contain_private_audio(&[t]));
            }
        }
        // SEC-301: a Game track captured with system loopback says it may carry voice.
        let loopback = track(
            AudioRole::Game,
            Some(vec![AudioRole::Game, AudioRole::Voice]),
        );
        assert!(loopback.may_contain_private_audio());
        assert!(!track(AudioRole::Game, Some(vec![])).may_contain_private_audio());
        // Explicit null reads as unknown too; `None` is omitted on write.
        let null: AudioTrackInfo =
            serde_json::from_str(&format!(r#"{MIX_NO_SOURCES},"sources":null}}"#)).unwrap();
        assert_eq!(null.sources, None);
        assert!(!serde_json::to_string(&null).unwrap().contains("sources"));
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchContext {
    pub match_id: MatchId,
    #[serde(default)]
    pub tournament_id: Option<TournamentId>,
    #[serde(default)]
    pub tournament_name: Option<String>,
    pub format: TeamFormat,
    pub region: Region,
    #[serde(default)]
    pub round: Option<u32>,
    /// Team display names, own team first when known.
    #[serde(default)]
    pub teams: Vec<String>,
    /// Map / level name reported by the game server's telemetry plugin (F-19). `None` (field
    /// omitted) when unknown; never inferred from anything else. See
    /// [`crate::telemetry::is_valid_map_name`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UploadStatus {
    NotUploaded,
    Queued,
    Uploading { bytes_sent: u64, bytes_total: u64 },
    Paused,
    Uploaded { uploaded_at: UnixMillis },
    Failed { error: String, retryable: bool },
}

/// A clip as stored in the desktop library and as **returned** by the backend. It is never a
/// request body: clients register clips with [`crate::api::RegisterClipRequest`], which has no
/// `owner`, `local_path` or `upload` (ADR-0011, C-5). The backend always fills `owner` and
/// `upload` from its own state and never returns `local_path`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipMetadata {
    pub id: ClipId,
    #[serde(default)]
    pub owner: Option<UserId>,
    pub created_at: UnixMillis,
    pub title: String,
    pub duration_ms: u64,
    pub video: VideoInfo,
    #[serde(default)]
    pub audio_tracks: Vec<AudioTrackInfo>,
    pub size_bytes: u64,
    /// Lowercase hex SHA-256 of the file. Used for dedupe and integrity.
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub highlight: Option<Highlight>,
    #[serde(default)]
    pub match_context: Option<MatchContext>,
    /// Absolute path on the user's machine (desktop only; never sent to the backend).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_path: Option<String>,
    pub upload: UploadStatus,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub tags: Vec<String>,
}
