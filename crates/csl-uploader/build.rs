//! Build guard for the dev-only `dev-loopback` feature (review R-08).
//!
//! `cfg(debug_assertions)` alone can be switched on in a release profile
//! (`CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true`), so the `compile_error!` in `lib.rs` is not
//! sufficient. Cargo sets `PROFILE=release` for the `release` profile and for every custom profile
//! that inherits from it, regardless of the debug-assertions setting, so we also refuse here.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PROFILE");
    let feature = std::env::var_os("CARGO_FEATURE_DEV_LOOPBACK").is_some();
    let profile = std::env::var("PROFILE").unwrap_or_default();
    if feature && profile == "release" {
        eprintln!(
            "error: the `dev-loopback` feature of csl-uploader is dev only (http loopback upload \
             storage); never build a release (PROFILE=release, including custom profiles \
             inheriting release) with it"
        );
        std::process::exit(1);
    }
}
