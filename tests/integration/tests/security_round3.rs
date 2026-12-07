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

/// SEC-313 (Info, open): a separate Voice/Microphone track whose `sources` omit its own role
/// (e.g. `role: voice, sources: ["game"]`, from a buggy or modified client) is treated as
/// carrying no private audio, so the server's `contains_private_audio` flag is false while the
/// admin SPA's per-track badge (`apps/admin/src/lib/audio.ts`) still says "voice". A track's
/// own private role should always count, whatever `sources` says (Agent 01).
#[test]
#[ignore = "SEC-313 open: AudioTrackInfo::may_contain ignores a private role when sources omit it"]
fn sec3_313_voice_role_track_is_private_whatever_its_sources_say() {
    for role in [AudioRole::Voice, AudioRole::Microphone] {
        let t = track(role, Some(vec![AudioRole::Game]));
        assert!(
            t.may_contain_private_audio(),
            "{role:?} track declared as game-only counts as non-private"
        );
    }
}
