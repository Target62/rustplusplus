# Agent 11 — Security & Anti-Cheat Compatibility

## 2026-12-06 — T3.1 Security audit (round 1)

### Tasks completed
1. Code-level review (not summaries) of `services/api` (every route, Steam OpenID, device flow,
   tokens, RBAC, IDOR, SQL, limits, logging, CORS, WebSocket, rate limiter, secret encryption,
   telemetry ingest, presign/quota/completion, audit), `csl-telemetry` (signing, ingest, replay,
   directory), `csl-storage`, `csl-uploader`, `csl-capture` (pipe ACL, IPC limits, `SaveClip`
   paths, `unsafe`), `csl-audio` (COM/unsafe, high level), the Oxide plugin, R2 Terraform.
2. Supply chain: `cargo audit` (cargo-audit 0.23.0, RustSec DB 1617 advisories) and
   `cargo deny check advisories licenses bans sources` (cargo-deny installed with `--locked`)
   against the proposed policy below; licence inventory of all 377 crates.
3. Findings report `docs/reviews/security-2026-12-round1.md`: 30 findings
   (**0 Critical, 4 High, 5 Medium, 13 Low, 8 Info**) + "verified OK" list.
4. `docs/security/anti-cheat-analysis.md` (API inventory with file:line, handle rights, comparison
   with mainstream recorders, residual risks, explicit no-approval statement, confirmation path).
5. `docs/security/privacy-data-inventory.md` (18-row data inventory, retention, GDPR gaps).
6. Regression tests `tests/integration/tests/security_round1.rs` (no other crate modified).

### Top findings
| ID | Sev | Where | Summary |
|---|---|---|---|
| SEC-001 | High | `services/api/src/auth/routes.rs:262-279,381-411` | Steam login state not bound to the browser: a forwarded genuine Steam URL logs the victim into the attacker's device request (account/admin takeover). |
| SEC-002 | High | `services/api/src/clips.rs:136-160,224-231` | "Verified" highlights forgeable: any rostered player can cite any match event; client kinds/score kept with `verified=true`. |
| SEC-003 | High | `services/api/src/realtime.rs:230-233,337-424` | Live enemy alive counts + kill feed pushed to both teams mid-round (competitive-integrity / cheat-aid risk). |
| SEC-004 | High | `crates/csl-contracts/src/settings.rs:124-133` | Discord voice + mic recorded by default and mixed into the uploaded track (GDPR, contradicts SECURITY.md). |
| SEC-005 | Med | `auth/routes.rs:29-72,249-260` | Device-code consent phishing; staff log in via device flow with 60-day refresh, no step-up. |
| SEC-006 | Med | `crates/csl-storage/src/r2.rs:303-311` | Presigned part URLs do not bind Content-Length (multi-TB storage abuse); sha256 never verified. |
| SEC-007 | Med | `auth/routes.rs:462-494`, `config.rs:113` | Open sign-up: 50 GiB per free Steam account. |
| SEC-008 | Med | `ratelimit.rs:17-33`, `state.rs:83-104` | IPv6 rotation bypass; O(n) scan under global lock past 50k keys; XFF hop semantics. |
| SEC-009 | Med | routes / `maintenance.rs` | No account deletion/export, no retention for audit IPs/telemetry. |

### Tests performed
```
cargo test -p csl-integration-tests --test security_round1
  test result: ok. 3 passed; 0 failed; 2 ignored
cargo test -p csl-integration-tests --test security_round1 -- --ignored
  sec_015_extreme_timestamp_is_rejected_without_panic ... FAILED (panics at signing.rs:54, overflow)
  sec_016_directory_requires_https ... FAILED (http:// base URL accepted)
  (release-mode check of SEC-015 arithmetic with -C overflow-checks=off: diff = i64::MIN, skew check passes)
cargo fmt --all --check                                   clean
cargo clippy -p csl-integration-tests --all-targets -- -D warnings   clean
cargo audit   -> 3 advisories: RUSTSEC-2026-0459 (libsqlite3-sys 0.30.1), RUSTSEC-2026-0385
                 (ctutils 0.4.2), RUSTSEC-2023-0071 (rsa 0.9.10, lockfile-only, not built)
cargo deny check advisories licenses bans sources (proposed deny.toml)
  -> advisories FAILED (the two real advisories above), bans ok, licenses ok, sources ok
```
Not run: Windows-only code (no Windows host; reviewed statically), live Steam/R2, desktop and admin
apps (not in the repository).

### Proposed `deny.toml` (workspace root; owner Agent 13)
```toml
[graph]
all-features = true
targets = ["x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu"]

[advisories]
version = 2
yanked = "deny"
# RUSTSEC-2023-0071 (rsa via sqlx-mysql) is lockfile-only and not in the built graph.
ignore = []

[licenses]
version = 2
confidence-threshold = 0.9
allow = [
    # Own crates; drop once `publish = false` is in [workspace.package] ([licenses.private] then applies).
    "LicenseRef-CSL-Proprietary",
    "MIT", "MIT-0", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib",
    "Unicode-3.0", "Unlicense", "CC0-1.0", "BSL-1.0", "CDLA-Permissive-2.0",
]
exceptions = []

[licenses.private]
ignore = true

[bans]
multiple-versions = "warn"
wildcards = "warn"          # "deny" after `publish = false` (path deps count as wildcards otherwise)
allow-wildcard-paths = true
deny = [
    { crate = "openssl-sys", reason = "use rustls" },
    { crate = "native-tls", reason = "use rustls" },
]

[sources]
unknown-registry = "deny"
unknown-git = "deny"
allow-registry = ["https://github.com/rust-lang/crates.io-index"]
```
Licence review: no GPL/AGPL/LGPL-only crates; `r-efi` is MIT OR Apache OR LGPL (MIT chosen);
`webpki-roots`/`webpki-root-certs` are CDLA-Permissive-2.0 (attribution in third-party notices);
`aws-lc-sys` (ISC/Apache/MIT/BSD-3, C code built from source) arrives via reqwest 0.13 `rustls`;
bundled SQLite is public domain. Installer must ship a third-party licence notice file.

### Files created
`docs/reviews/security-2026-12-round1.md`, `docs/security/anti-cheat-analysis.md`,
`docs/security/privacy-data-inventory.md`, `tests/integration/tests/security_round1.rs`, this report.
No production code modified.

### Outstanding issues
* Desktop app (`apps/desktop`: WebView CSP, Tauri capabilities/asset scope, credential storage,
  updater signing, hotkeys) and admin SPA were not reviewable — schedule round 2 when merged.
* External: EAC/Facepunch/CSL confirmation (analysis §6) — no approval claimed.

### Dependencies on other agents
* **Agent 08 (backend)**: SEC-001, 002, 003, 005, 007, 008, 009, 010, 012, 013, 018, 021, 023,
  024, 026, 028, 030; dependency bump rusqlite ≥ 0.41 (SEC-022, csl-localdb).
* **Agent 06 (cloud)**: SEC-006 (sign content-length/checksum), 014, 017, 029; `cargo update -p ctutils`.
* **Agent 05 (CSL integration)**: SEC-015, SEC-016 (un-ignore the tests with the fix), SEC-020.
* **Agent 01 (contracts) + 03 + 07**: SEC-004 default voice/mic off (ADR), strip on upload.
* **Agent 02 / 03**: SEC-011 (clips root), SEC-019 (no game-process handles), SEC-025, SEC-027.
* **Agent 13 (DevOps)**: add `deny.toml` above + `cargo deny` / `cargo audit` CI job; set
  `publish = false` in `[workspace.package]`; code signing (anti-cheat §5).
* **Lead / CSL**: decision on live match data policy (SEC-003) and sign-up scope (SEC-007);
  SECURITY.md should link the new documents (Agent 11 owns it; updated in a later round once the
  lead accepts the findings).

### Recommended next steps
1. Fix the four High findings before any tournament pilot; re-test with the tests listed in the
   findings report. 2. Round 2 audit after the desktop/admin apps land and after the fixes.
3. Start the CSL → Facepunch → EAC confirmation thread with the anti-cheat analysis.
