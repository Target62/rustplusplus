//! Optional Windows version resource (VERSIONINFO) for `csl-recorder.exe`, so crash dumps,
//! Task Manager and WER show the product and version.
//!
//! Dependency-free. Runs only when building for `*-windows-msvc` on a Windows host where the
//! Windows SDK resource compiler (`rc.exe`) is found (`$RC`, `PATH`, or the Windows Kits bin
//! folder); a Windows build without it prints a warning and links without the resource.
//! Other hosts do nothing, so `cargo check --target x86_64-pc-windows-msvc` on Linux keeps
//! working.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RC");
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    // Cross-checking from another host (`cargo check --target …-windows-msvc` on Linux)
    // never links, so there is nothing to embed.
    if var("CARGO_CFG_TARGET_OS") != "windows" || !cfg!(windows) {
        return;
    }
    if var("CARGO_CFG_TARGET_ENV") != "msvc" {
        skip("needs the MSVC toolchain");
        return;
    }
    let Some(rc) = find_rc() else {
        skip("rc.exe (Windows SDK) not found; set RC=<path to rc.exe>");
        return;
    };
    let Some(out) = std::env::var_os("OUT_DIR").map(PathBuf::from) else {
        skip("OUT_DIR not set");
        return;
    };
    let script = out.join("csl-recorder.rc");
    let res = out.join("csl-recorder.res");
    if let Err(e) = std::fs::write(&script, version_rc()) {
        skip(&format!("cannot write {}: {e}", script.display()));
        return;
    }
    let status = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&script)
        .status();
    match status {
        Ok(s) if s.success() => {
            // link.exe accepts compiled resources as inputs.
            println!("cargo:rustc-link-arg-bin=csl-recorder={}", res.display());
        }
        Ok(s) => skip(&format!("{} failed: {s}", rc.display())),
        Err(e) => skip(&format!("cannot run {}: {e}", rc.display())),
    }
}

fn skip(why: &str) {
    println!("cargo:warning=csl-recorder version resource skipped: {why}");
}

fn version_rc() -> String {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let mut parts = version
        .split(|c: char| !c.is_ascii_digit())
        .map(|p| p.parse::<u16>().unwrap_or(0));
    let (a, b, c) = (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    );
    format!(
        r#"#include <winver.h>
VS_VERSION_INFO VERSIONINFO
FILEVERSION {a},{b},{c},0
PRODUCTVERSION {a},{b},{c},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS VOS_NT_WINDOWS32
FILETYPE VFT_APP
FILESUBTYPE VFT2_UNKNOWN
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "CSL Capture"
            VALUE "FileDescription", "CSL Capture recorder"
            VALUE "FileVersion", "{version}"
            VALUE "InternalName", "csl-recorder"
            VALUE "OriginalFilename", "csl-recorder.exe"
            VALUE "ProductName", "CSL Capture"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#
    )
}

/// `$RC`, then `rc.exe` on `PATH`, then the newest Windows 10/11 SDK.
fn find_rc() -> Option<PathBuf> {
    if let Some(rc) = std::env::var_os("RC").map(PathBuf::from)
        && rc.is_file()
    {
        return Some(rc);
    }
    if let Some(path) = std::env::var_os("PATH")
        && let Some(rc) = std::env::split_paths(&path)
            .map(|d| d.join("rc.exe"))
            .find(|p| p.is_file())
    {
        return Some(rc);
    }
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        _ => "x64",
    };
    let kits = std::env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"))
        .join(r"Windows Kits\10\bin");
    newest_sdk_rc(&kits, arch)
}

fn newest_sdk_rc(kits: &Path, arch: &str) -> Option<PathBuf> {
    let mut versions: Vec<PathBuf> = std::fs::read_dir(kits)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("10."))
        })
        .collect();
    // "10.0.22621.0" style names; compare numerically.
    versions.sort_by_key(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .map(|n| {
                n.split('.')
                    .map(|x| x.parse::<u32>().unwrap_or(0))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    versions
        .into_iter()
        .rev()
        .map(|v| v.join(arch).join("rc.exe"))
        .find(|p| p.is_file())
}
