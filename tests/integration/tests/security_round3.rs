//! Security regression tests, round 3 (Agent 11, `docs/reviews/security-2026-12-round3.md`).
//!
//! QA area (Agent 12): this file is added by Agent 11 and named for the review it belongs to.
//! Only crates the integration package already depends on are used (`csl-contracts`,
//! `serde_json`), plus read-only scans of the repository's own sources and manifests, so no
//! other crate or manifest is modified.
//!
//! * Tests without `#[ignore]` pin controls verified in round 3; they must keep passing.
//! * Tests marked `#[ignore = "SEC-3xx ..."]` reproduce an open finding and FAIL today. The owning
//!   agent removes the `#[ignore]` together with the fix
//!   (`cargo test -p csl-integration-tests --test security_round3 -- --ignored`).
//!
//! Source scans are deliberately narrow (exact API names, exact manifest sections) so that
//! they fail on a real regression, not on a refactor.

use csl_contracts::audio_names;
use csl_contracts::clip::{
    AudioCodec, AudioRole, AudioTrackInfo, tracks_may_contain_private_audio,
};
use csl_contracts::paths::{PathFlavor, check_clip_file, check_local_dir};
use std::path::{Path, PathBuf};

/// Repository root (`tests/integration/../..`).
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repository root")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(repo().join(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

/// Every `*.rs` file below `rel` (no `target/`, no `node_modules/`).
fn rust_files(rel: &str) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name();
            if name == "target" || name == "node_modules" || name == ".git" {
                continue;
            }
            match e.file_type() {
                Ok(t) if t.is_dir() => walk(&p, out),
                Ok(t) if t.is_file() && p.extension().is_some_and(|x| x == "rs") => out.push(p),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(&repo().join(rel), &mut out);
    out
}

/// Occurrences of `ident` as a whole identifier (not a prefix of a longer one).
fn mentions_ident(text: &str, ident: &str) -> bool {
    text.match_indices(ident).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + ident.len()..].chars().next();
        let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        !word(before) && !word(after)
    })
}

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

// ------------------------------------------------------------------ hard rules (CLAUDE.md)

/// Hard rule: no game-process memory access, injection, hooks or synthetic input anywhere in
/// the product code (recorder, audio, desktop core, backend, tools). SEC-019 (fixed in T2.13b):
/// the only `OpenProcess` left is the recorder's least-privilege query of its own pipe client
/// (the desktop app, SEC-205), never the game.
#[test]
fn sec3_ok_hard_rules_no_memory_access_injection_or_hooks() {
    const FORBIDDEN: &[&str] = &[
        "ReadProcessMemory",
        "WriteProcessMemory",
        "VirtualAllocEx",
        "VirtualProtectEx",
        "CreateRemoteThread",
        "CreateRemoteThreadEx",
        "NtReadVirtualMemory",
        "NtWriteVirtualMemory",
        "SetWindowsHookEx",
        "SetWindowsHookExW",
        "SetWinEventHook",
        "QueueUserAPC",
        "PROCESS_VM_READ",
        "PROCESS_VM_WRITE",
        "PROCESS_VM_OPERATION",
        "PROCESS_ALL_ACCESS",
        "PROCESS_CREATE_THREAD",
        "SendInput",
        "keybd_event",
        "mouse_event",
    ];
    let mut hits = Vec::new();
    let mut open_process = Vec::new();
    for root in [
        "crates",
        "services/api/src",
        "apps/desktop/src-tauri/src",
        "tools/perf",
    ] {
        for f in rust_files(root) {
            let text = std::fs::read_to_string(&f).unwrap();
            for api in FORBIDDEN {
                if mentions_ident(&text, api) {
                    hits.push(format!("{}: {api}", f.display()));
                }
            }
            if mentions_ident(&text, "OpenProcess") {
                open_process.push(f.strip_prefix(repo()).unwrap().to_path_buf());
            }
        }
    }
    assert!(hits.is_empty(), "forbidden process/input APIs: {hits:#?}");
    assert_eq!(
        open_process,
        vec![PathBuf::from("crates/csl-capture/src/win/pipe.rs")],
        "OpenProcess outside the SEC-205 pipe-client check (SEC-019)"
    );
}

/// Hard rule: never claim EAC/Facepunch approval. The installer texts and the Windows bundle
/// metadata (ADR-0015 amendment 2, "Official CSL partner") may mention Facepunch or Easy
/// Anti-Cheat only in a non-affiliation sentence, and never use approval words.
#[test]
fn sec3_ok_installer_and_bundle_never_claim_eac_or_facepunch_endorsement() {
    let conf: serde_json::Value =
        serde_json::from_str(&read("apps/desktop/src-tauri/tauri.conf.json")).unwrap();
    let bundle = &conf["bundle"];
    let mut texts: Vec<String> = [
        "publisher",
        "shortDescription",
        "longDescription",
        "copyright",
    ]
    .iter()
    .filter_map(|k| bundle[*k].as_str().map(str::to_owned))
    .collect();
    assert_eq!(texts.len(), 4, "bundle metadata fields missing");
    let nsh = read("apps/desktop/src-tauri/windows/installer-hooks.nsh");
    texts.extend(
        nsh.lines()
            .filter(|l| l.trim_start().starts_with("!define MUI_"))
            .map(str::to_owned),
    );
    for t in &texts {
        // Sentence-level check: a sentence naming Facepunch/EAC must deny affiliation.
        for sentence in t.split(['.', '\n']) {
            let s = sentence.to_ascii_lowercase();
            let names_them = s.contains("facepunch")
                || s.contains("easy anti-cheat")
                || s.contains("easyanticheat")
                || s.split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|w| w == "eac");
            if names_them {
                assert!(
                    s.contains("not affiliated") || s.contains("not endorsed"),
                    "Facepunch/EAC named without a non-affiliation statement: {sentence:?}"
                );
            }
            for word in [
                "approved",
                "certified",
                "whitelisted",
                "ban-safe",
                "ban safe",
            ] {
                assert!(
                    !s.contains(word),
                    "approval wording {word:?} in installer text: {sentence:?}"
                );
            }
        }
    }
    assert!(
        texts.iter().any(|t| t
            .contains("not affiliated with or endorsed by Facepunch Studios or Easy Anti-Cheat")),
        "the installer must carry the non-affiliation line"
    );
}

// ------------------------------------------------------------------ SEC-211 URL policy

/// SEC-211 (uploader part URLs): `UrlPolicy::allow_loopback_http` exists only with the
/// `csl-uploader/dev-loopback` cargo feature. No manifest may enable that feature outside a
/// `[dev-dependencies]` section, so no release artefact (desktop, API, tools) can carry the
/// http-loopback bypass; the desktop sources never call it.
#[test]
fn sec3_ok_211_dev_loopback_is_never_a_normal_dependency_feature() {
    let mut manifests = vec![PathBuf::from("Cargo.toml")];
    for dir in [
        "crates",
        "services",
        "apps/desktop/src-tauri",
        "tests",
        "tools",
    ] {
        let mut stack = vec![repo().join(dir)];
        while let Some(d) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                let n = e.file_name();
                if n == "target" || n == "node_modules" {
                    continue;
                }
                if p.is_dir() {
                    stack.push(p);
                } else if n == "Cargo.toml" {
                    manifests.push(p.strip_prefix(repo()).unwrap().to_path_buf());
                }
            }
        }
    }
    assert!(
        manifests
            .iter()
            .any(|m| m.ends_with("apps/desktop/src-tauri/Cargo.toml")),
        "desktop manifest not scanned: {manifests:?}"
    );
    for m in &manifests {
        let text = std::fs::read_to_string(repo().join(m)).unwrap();
        let mut section = String::new();
        for line in text.lines() {
            let l = line.trim();
            if l.starts_with('[') {
                section = l.to_owned();
                continue;
            }
            if l.starts_with('#') || !l.contains("dev-loopback") {
                continue;
            }
            // The uploader declares the feature; the desktop may forward it as its own opt-in
            // feature (T2.20) only because `lib.rs` refuses to compile it without
            // `debug_assertions` (checked below).
            let declares_feature = (m.ends_with("crates/csl-uploader/Cargo.toml")
                || m.ends_with("apps/desktop/src-tauri/Cargo.toml"))
                && section == "[features]"
                && l.starts_with("dev-loopback");
            let dev_only = section.contains("dev-dependencies");
            assert!(
                declares_feature || dev_only,
                "{}: `dev-loopback` enabled outside [dev-dependencies] (section {section}): {l}",
                m.display()
            );
        }
    }
    // The desktop's own `dev-loopback` feature must be a compile error in release builds.
    let lib = std::fs::read_to_string(repo().join("apps/desktop/src-tauri/src/lib.rs")).unwrap();
    assert!(
        lib.contains(r#"#[cfg(all(feature = "dev-loopback", not(debug_assertions)))]"#)
            && lib.contains("compile_error!"),
        "apps/desktop/src-tauri/src/lib.rs must refuse `dev-loopback` without debug_assertions"
    );
    // Every desktop call that enables http-loopback storage URLs sits behind that feature.
    for f in rust_files("apps/desktop/src-tauri/src") {
        let text = std::fs::read_to_string(&f).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            if l.trim_start().starts_with("//") || !l.contains("allow_loopback_http") {
                continue;
            }
            let gated = lines[i.saturating_sub(4)..i]
                .iter()
                .any(|p| p.contains(r#"#[cfg(feature = "dev-loopback")]"#));
            assert!(
                gated,
                "{}:{}: `allow_loopback_http` outside `#[cfg(feature = \"dev-loopback\")]`",
                f.display(),
                i + 1
            );
        }
    }
}

// ------------------------------------------------------------------ SEC-206 paths

/// SEC-206 / SEC-011 (fixed in T2.13b/T2.13c): the shared lexical rules for the clips folder
/// and the recorder's `SaveClip` target, Windows flavour (what ships), checked on any OS.
#[test]
fn sec3_ok_206_windows_clip_paths_stay_local_and_plain() {
    let w = PathFlavor::Windows;
    for ok in [
        r"C:\Users\p\Videos\CSL Capture\clip-20261207-101010-deadbeef.mp4",
        r"d:/clips/a.MP4",
    ] {
        assert!(check_clip_file(ok, w).is_ok(), "{ok:?} refused");
    }
    for bad in [
        r"\\attacker.example\share\x.mp4",
        r"//attacker.example/share/x.mp4",
        r"\/attacker.example\share\x.mp4",
        r"\\?\C:\clips\x.mp4",
        r"\\?\UNC\attacker.example\share\x.mp4",
        r"\\.\pipe\x.mp4",
        r"\??\C:\clips\x.mp4",
        r"C:clips\x.mp4",
        r"\clips\x.mp4",
        r"clips\x.mp4",
        r"C:\clips\..\Windows\x.mp4",
        r"C:\clips\x.mp4:stream",
        r"C:\clips\NUL.mp4",
        r"C:\clips\com1.mp4",
        r"C:\clips\CONIN$.mp4",
        r"C:\clips\x.mp4.",
        r"C:\clips\x.mp4 ",
        r"C:\clips\x.exe",
        r"C:\clips\.mp4",
        "C:\\clips\\x\u{0}.mp4",
        "C:\\clips\\x\n.mp4",
    ] {
        assert!(check_clip_file(bad, w).is_err(), "{bad:?} accepted");
    }
    let long = format!(r"C:\{}\x.mp4", "a".repeat(1100));
    assert!(
        check_clip_file(&long, w).is_err(),
        "over-long path accepted"
    );
    for bad_dir in [r"\\server\share", r"\\?\C:\clips", r"C:clips", r"C:\a\..\b"] {
        assert!(check_local_dir(bad_dir, w).is_err(), "{bad_dir:?} accepted");
    }
}

// ------------------------------------------------------------------ SEC-201 contract

/// SEC-201 (contract, ADR-0013 amendment): a source list naming `mix` is malformed and read as
/// unknown (fail closed), duplicates are canonicalised away, and a separate Game track that
/// says it carries voice counts as private. SEC-301's fix (system-loopback Game audio) relies
/// on that last rule.
#[test]
fn sec3_ok_201_source_lists_fail_closed() {
    let base = r#"{"index":1,"role":"game","codec":"aac","sample_rate":48000,"channels":2,"bitrate_kbps":160"#;
    let parse = |extra: &str| -> AudioTrackInfo {
        serde_json::from_str(&format!("{base}{extra}}}")).unwrap()
    };
    let with_mix = parse(r#","sources":["game","mix"]"#);
    assert_eq!(
        with_mix.sources, None,
        "a list naming mix must read as unknown"
    );
    let dup = parse(r#","sources":["voice","game","voice","game","game"]"#);
    assert_eq!(
        dup.sources.as_deref(),
        Some(&[AudioRole::Game, AudioRole::Voice][..])
    );
    let game_with_voice = track(
        AudioRole::Game,
        Some(vec![AudioRole::Game, AudioRole::Voice]),
    );
    assert!(tracks_may_contain_private_audio(&[game_with_voice]));
    let unknown_mix = track(AudioRole::Mix, None);
    let silent_mix = track(AudioRole::Mix, Some(vec![]));
    assert!(tracks_may_contain_private_audio(&[unknown_mix]));
    assert!(!tracks_may_contain_private_audio(&[silent_mix]));
}

/// SEC-313 (fixed in T2.23): a separate Voice/Microphone track whose `sources` omit its own
/// role (e.g. `role: voice, sources: ["game"]`, from a buggy or modified client) used to be
/// treated as carrying no private audio, so the server's `contains_private_audio` flag was
/// false while the admin SPA's per-track badge (`apps/admin/src/lib/audio.ts`) still said
/// "voice". A track's own private role always counts, whatever `sources` says.
#[test]
fn sec3_313_voice_role_track_is_private_whatever_its_sources_say() {
    for role in [AudioRole::Voice, AudioRole::Microphone] {
        let t = track(role, Some(vec![AudioRole::Game]));
        assert!(
            t.may_contain_private_audio(),
            "{role:?} track declared as game-only counts as non-private"
        );
    }
}

// ------------------------------------------------------------------ 2026-12-07 status update
//
// Pins for the round-3 fixes verified in the "2026-12-07 status update" of
// `docs/reviews/security-2026-12-round3.md` (T2.27). csl-audio, csl-capture and the desktop
// crate are not dependencies of this package, so their rules are pinned with narrow scans of
// the exact lines that implement them (whitespace-normalised); the contract side is exercised
// for real.

/// `text` with every run of whitespace collapsed to one space, for multi-line source pins.
fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn assert_has(rel: &str, needle: &str, why: &str) {
    let text = squash(&read(rel));
    assert!(
        text.contains(&squash(needle)),
        "{rel}: missing `{needle}` ({why})"
    );
}

/// SEC-301 (fixed on the recorder side in T2.23): a Game track captured with the opt-in
/// system-loopback fallback is written as `Game (system loopback)`, which reads back as
/// `[game, voice]`, and that layout counts as private everywhere the contract decides
/// (desktop gate, server `contains_private_audio`, admin badge). A plain `Game` track does not.
#[test]
fn sec3_301_game_system_loopback_track_parses_as_game_and_voice_and_is_private() {
    // csl-audio: what system loopback may carry.
    assert_has(
        "crates/csl-audio/src/route.rs",
        "pub const SYSTEM_LOOPBACK_SOURCES: SourceSet = \
         SourceSet::only(AudioRole::Game).union(SourceSet::only(AudioRole::Voice));",
        "system loopback carries game and voice",
    );
    // The handler name for that set (T2.32/T2.36: one vocabulary in csl-contracts, used by the
    // csl-capture writer and parser and by the server's file audio check, SEC-305): written as
    // `Game (system loopback)`, parsed back to [game, voice], classified as private.
    let name = audio_names::audio_track_handler_name(
        AudioRole::Game,
        &[AudioRole::Game, AudioRole::Voice],
    );
    assert_eq!(name, audio_names::GAME_SYSTEM_LOOPBACK_HANDLER_NAME);
    assert_eq!(name, "Game (system loopback)");
    let parsed = audio_names::parse_audio_handler_name(&name).expect("written name parses");
    assert_eq!(parsed.role, AudioRole::Game);
    assert_eq!(
        parsed.sources.as_deref(),
        Some(&[AudioRole::Game, AudioRole::Voice][..])
    );
    assert_eq!(
        audio_names::classify_audio_handler_name(&name),
        audio_names::AudioNameClass::Private
    );
    // Control: process-loopback Game is clean.
    let game = audio_names::audio_track_handler_name(AudioRole::Game, &[AudioRole::Game]);
    assert_eq!(
        audio_names::classify_audio_handler_name(&game),
        audio_names::AudioNameClass::Clean
    );
    // csl-capture writes and parses through that module (no private copy of the vocabulary).
    let handler = "crates/csl-capture/src/mux/handler.rs";
    assert_has(
        handler,
        "audio_names::audio_track_handler_name(",
        "writer uses the shared vocabulary",
    );
    assert_has(
        handler,
        "audio_names::parse_audio_handler_name(",
        "parser uses the shared vocabulary",
    );
    // The same layout as contract metadata (golden fixture written by the recorder side).
    let fixture: AudioTrackInfo = serde_json::from_str(&read(
        "tests/integration/fixtures/contracts/clip/audio_track_info_game_system_loopback.json",
    ))
    .unwrap();
    assert_eq!(fixture.role, AudioRole::Game);
    assert_eq!(
        fixture.sources.as_deref(),
        Some(&[AudioRole::Game, AudioRole::Voice][..])
    );
    assert!(fixture.may_contain(AudioRole::Voice));
    assert!(fixture.may_contain_private_audio());
    // A clip of Game + Mix, both on system loopback: private as a whole, so the upload gate
    // strips both and refuses ("no audio left") unless voice uploads are allowed.
    let both = [
        track(
            AudioRole::Mix,
            Some(vec![AudioRole::Game, AudioRole::Voice]),
        ),
        track(
            AudioRole::Game,
            Some(vec![AudioRole::Game, AudioRole::Voice]),
        ),
    ];
    assert!(both.iter().all(AudioTrackInfo::may_contain_private_audio));
    // Control: process-loopback Game audio is not private.
    assert!(!tracks_may_contain_private_audio(&[
        track(AudioRole::Game, Some(vec![AudioRole::Game])),
        track(AudioRole::Mix, Some(vec![AudioRole::Game])),
    ]));
}

/// SEC-301: the system-loopback fallback is opt-in. `AudioSettings` defaults it off, settings
/// files written before the field existed read as off, only the Game source may use it, and
/// nothing in csl-audio hard-codes `fallback_to_system: true` again (the round-3 bug).
#[test]
fn sec3_301_system_loopback_fallback_is_off_by_default() {
    use csl_contracts::settings::{AppSettings, AudioSettings};
    assert!(!AudioSettings::default().allow_system_loopback_fallback);
    assert!(!AppSettings::default().audio.allow_system_loopback_fallback);
    // Older settings file: the key is absent.
    let mut old = serde_json::to_value(AudioSettings::default()).unwrap();
    old.as_object_mut()
        .unwrap()
        .remove("allow_system_loopback_fallback")
        .expect("field is serialised");
    let old: AudioSettings = serde_json::from_value(old).unwrap();
    assert!(!old.allow_system_loopback_fallback);
    // Golden default fixture (what every client reads as the default).
    let fixture: serde_json::Value = serde_json::from_str(&read(
        "tests/integration/fixtures/contracts/settings/audio_settings_default.json",
    ))
    .unwrap();
    assert_eq!(fixture["allow_system_loopback_fallback"], false);
    // Voice and microphone defaults (ADR-0013) are unchanged.
    let d = AudioSettings::default();
    assert!(d.game.enabled && !d.voice.enabled && !d.microphone.enabled);
    assert!(!d.include_voice_in_mix);

    assert_has(
        "crates/csl-audio/src/route.rs",
        "pub fn system_fallback_allowed(role: AudioRole, settings: &AudioSettings) -> bool { \
         role == AudioRole::Game && settings.allow_system_loopback_fallback }",
        "Game only, and only when opted in",
    );
    assert_has(
        "crates/csl-audio/src/win/mod.rs",
        "let fallback_to_system = crate::route::system_fallback_allowed(*role, settings);",
        "capture targets take the fallback from the setting",
    );
    for f in rust_files("crates/csl-audio/src") {
        let text = squash(&std::fs::read_to_string(&f).unwrap());
        assert!(
            !text.contains("fallback_to_system: true"),
            "{}: hard-coded system-loopback fallback (SEC-301)",
            f.display()
        );
    }
}

/// SEC-301: only "not implemented" and "class not registered" mean process loopback is
/// missing; every other activation error is transient and never switches the route (the
/// round-3 code mapped every error to `Unsupported`, which was sticky).
#[test]
fn sec3_301_only_not_supported_activation_errors_change_the_route() {
    let route = "crates/csl-audio/src/route.rs";
    assert_has(
        route,
        "pub const HRESULT_E_NOTIMPL: i32 = 0x8000_4001_u32 as i32;",
        "E_NOTIMPL",
    );
    assert_has(
        route,
        "pub const HRESULT_REGDB_E_CLASSNOTREG: i32 = 0x8004_0154_u32 as i32;",
        "REGDB_E_CLASSNOTREG",
    );
    assert_has(
        route,
        "match hresult { HRESULT_E_NOTIMPL | HRESULT_REGDB_E_CLASSNOTREG => \
         ActivationFailure::Unsupported, _ => ActivationFailure::Failed, }",
        "classifier",
    );
    assert_has(
        route,
        "ActivationFailure::Failed => false,",
        "a transient failure never changes the route",
    );
}

/// SEC-301: the recorder reports how Game audio is captured, and a mode from a newer recorder
/// is read as `unknown` (which the desktop must treat like system loopback) instead of failing
/// the status frame.
#[test]
fn sec3_301_recorder_reports_the_game_audio_mode() {
    use csl_contracts::recorder::{GameAudioMode, RecorderStatus};
    let st: RecorderStatus = serde_json::from_str(&read(
        "tests/integration/fixtures/contracts/recorder/status_game_audio_system_loopback.json",
    ))
    .unwrap();
    assert_eq!(st.game_audio_mode, Some(GameAudioMode::SystemLoopback));
    let newer: RecorderStatus =
        serde_json::from_str(r#"{"state":"buffering","game_audio_mode":"virtual_cable"}"#).unwrap();
    assert_eq!(newer.game_audio_mode, Some(GameAudioMode::Unknown));
    let older: RecorderStatus = serde_json::from_str(r#"{"state":"buffering"}"#).unwrap();
    assert_eq!(older.game_audio_mode, None);
}

/// SEC-302, SEC-303, SEC-312 (fixed in T2.20, desktop crate, its own workspace): the
/// controls and their regression tests stay in place. The tests themselves run in the desktop
/// crate (`cargo test` in `apps/desktop/src-tauri`); this pin fails if one is removed or
/// ignored, or if the gates that stop cross-account uploads are taken out.
#[test]
fn sec3_302_303_312_desktop_controls_and_tests_stay_in_place() {
    let desktop_tests = [
        (
            "apps/desktop/src-tauri/src/uploads.rs",
            "sec_302_queue_as_a_sign_out_sign_in_as_b_nothing_uploads",
        ),
        (
            "apps/desktop/src-tauri/src/uploads.rs",
            "sec_302_startup_holds_uploads_of_anyone_but_the_confirmed_account",
        ),
        (
            "apps/desktop/src-tauri/src/uploads.rs",
            "sec_303_turning_voice_off_reaches_queued_uploads",
        ),
        (
            "apps/desktop/src-tauri/src/auth.rs",
            "relogin_revokes_the_replaced_session_on_the_server",
        ),
        (
            "apps/desktop/src-tauri/src/realtime.rs",
            "revocation_of_a_replaced_session_reconnects_with_the_new_one",
        ),
    ];
    for (rel, name) in desktop_tests {
        let text = read(rel);
        let lines: Vec<&str> = text.lines().collect();
        let at = lines
            .iter()
            .position(|l| l.contains(&format!("fn {name}(")))
            .unwrap_or_else(|| panic!("{rel}: test `{name}` is gone"));
        let attrs = &lines[at.saturating_sub(3)..at];
        assert!(
            attrs.iter().any(|l| l.contains("test]")),
            "{rel}: `{name}` is not a test"
        );
        assert!(
            !attrs.iter().any(|l| l.contains("#[ignore")),
            "{rel}: `{name}` is ignored"
        );
    }
    // SEC-302: no token for a session whose account the upload queue has not confirmed …
    assert_has(
        "apps/desktop/src-tauri/src/auth.rs",
        "if confirmed != Some(generation) { return Err(csl_uploader::BackendError::Auth(",
        "token gate",
    );
    // … and never a resume or retry into another account's library.
    assert_has(
        "apps/desktop/src-tauri/src/uploads.rs",
        "Some(owner) if owner != account => return Err(other_account_error()),",
        "owner check on resume/retry",
    );
    // SEC-303: withdrawing voice consent reaches queued uploads.
    assert_has(
        "apps/desktop/src-tauri/src/uploads.rs",
        "if was_voice_on && !s.upload_voice_tracks {",
        "consent withdrawal",
    );
    // SEC-312: the replaced session is revoked after the re-login completes.
    assert_has(
        "apps/desktop/src-tauri/src/core.rs",
        "poller.revoke_replaced().await;",
        "re-login revoke",
    );
}

/// SEC-306 (fixed, lead 868c4f4): the admin per-track badge mirrors
/// `AudioTrackInfo::may_contain_private_audio`, so a `Game (system loopback)` track
/// (`sources: ["game","voice"]`) gets the voice badge and a Voice/Mic track always does.
#[test]
fn sec3_306_admin_badge_mirrors_the_contract() {
    let audio = "apps/admin/src/lib/audio.ts";
    assert_has(
        audio,
        "if (isPersonal(t.role)) return true;",
        "SEC-313 rule",
    );
    assert_has(
        audio,
        "if (t.sources != null) return t.sources.some(isPersonal);",
        "sources decide for every role",
    );
    assert_has(
        audio,
        "return t.role === 'mix';",
        "unknown Mix fails closed",
    );
    assert_has(
        "apps/admin/src/lib/__tests__/audio.test.ts",
        "expect(mayContainVoice({ role: 'game', sources: ['game', 'voice'] })).toBe(true);",
        "admin test for the SEC-301 layout",
    );
}

/// SEC-309 (fixed in T2.23, type-checked only): the activation parameters live on the heap,
/// owned by the completion handler, so an activation timeout no longer frees memory the
/// pending operation may still read.
#[test]
fn sec3_309_activation_params_are_owned_by_the_completion_handler() {
    let capture = "crates/csl-audio/src/win/capture.rs";
    assert_has(
        capture,
        "struct ActivationHandler { done: Arc<(Mutex<bool>, Condvar)>, _blob: ActivationBlob, }",
        "handler owns the blob",
    );
    assert_has(
        capture,
        "_blob: blob, } .into();",
        "the blob is moved into the handler before activation",
    );
}

// ------------------------------------------------------------------ still open (2026-12-07)

/// SEC-301, desktop part (fixed in T2.24): a Settings toggle for
/// `allow_system_loopback_fallback` (its copy, kept in a shared text module, says "captures every
/// app's sound, including voice chat") and a warning while `game_audio_mode` is
/// `system_loopback` or `unknown`.
#[test]
fn sec3_301_desktop_shows_the_fallback_toggle_and_warning() {
    let mut toggle_ui = false;
    let mut toggle_copy = false;
    let mut warning = false;
    let mut stack = vec![repo().join("apps/desktop/src")];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            let n = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if !n.starts_with("__") && n != "test" && n != "dev" {
                    stack.push(p);
                }
                continue;
            }
            let source = n.ends_with(".tsx") || n.ends_with(".ts");
            if !source || n.contains(".test.") || n == "contracts.ts" {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap();
            toggle_ui |= n.ends_with(".tsx") && text.contains("allow_system_loopback_fallback");
            toggle_copy |= text.contains("captures every app's sound, including voice chat");
            // The desktop warns for every mode except `process_loopback`/`unavailable` (fail
            // closed, so `system_loopback` and future modes), with this text.
            warning |= text.contains("recorded from your whole PC, including voice chat");
        }
    }
    assert!(
        toggle_ui && toggle_copy,
        "no Settings toggle for the system-loopback fallback with the required copy"
    );
    assert!(warning, "no warning while game audio is on system loopback");
}

/// SEC-304(b) (fixed in T2.28/T2.29): an explicit upload host list replaces the
/// `*.r2.cloudflarestorage.com` default, so another Cloudflare account's bucket is refused. With
/// an empty list the default stays (dev/tests) and `uses_r2_wildcard()` says so. The desktop's
/// thumbnail check goes through the same csl-uploader policy (no second R2 rule).
#[test]
fn sec3_304_storage_urls_are_pinned_to_our_r2_account() {
    use csl_uploader::{UrlPolicy, parse_host_list};
    let api = "https://api.csl.example";
    let pinned = UrlPolicy::for_api(api, parse_host_list("acc123.r2.cloudflarestorage.com"));
    assert!(!pinned.uses_r2_wildcard());
    assert!(
        pinned
            .check("https://acc123.r2.cloudflarestorage.com/csl-clips/u/c.mp4?partNumber=1")
            .is_ok()
    );
    assert!(
        pinned
            .check("https://attacker9.r2.cloudflarestorage.com/b/c.mp4?partNumber=1")
            .is_err(),
        "an explicit host list must refuse another account's R2 bucket"
    );
    let default = UrlPolicy::for_api(api, parse_host_list(""));
    assert!(default.uses_r2_wildcard());

    let desktop = read("apps/desktop/src-tauri/src/url_policy.rs");
    assert!(
        desktop.contains("UrlPolicy::for_api") && !desktop.contains("ends_with(R2_SUFFIX)"),
        "desktop thumbnail URLs must use the csl-uploader policy, not their own R2 rule"
    );
}

/// SEC-310 (fixed in T2.28/T2.31): the brand-art copy never writes through a link at the
/// destination: it `lstat`s and removes what is there, then creates the file exclusively
/// (`flag: 'wx'`), which fails rather than follow a link planted in between.
#[test]
fn sec3_310_brand_copy_never_writes_through_a_destination_link() {
    for rel in ["apps/desktop/vite.config.ts", "apps/admin/vite.config.ts"] {
        let text = read(rel);
        assert!(
            text.contains("lstatSync("),
            "{rel}: destination is not checked with lstat"
        );
        let writes: Vec<&str> = text
            .lines()
            .filter(|l| l.contains("writeFileSync("))
            .collect();
        assert!(!writes.is_empty(), "{rel}: brand-art write not found");
        for w in writes {
            assert!(
                w.contains("flag: 'wx'") || w.contains("flag: \"wx\""),
                "{rel}: `{}` may follow a destination link (needs flag 'wx')",
                w.trim()
            );
        }
    }
}
