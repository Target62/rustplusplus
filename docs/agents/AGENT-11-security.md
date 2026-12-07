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

## 2026-12-06 — T3.1b Security audit (round 2)

Code audited: `claude/csl-capture-multi-agent-9c4sq9` @ `cedd244` (includes T2.9: sha256
verifier/quarantine, immediate session revocation, `CSL_WS_REVALIDATE_S`, `CSL_MAINT_SHA256_*`).
Full report: `docs/reviews/security-2026-12-round2.md`.

### Tasks completed
1. **Round-1 regression check** (30 findings, file:line evidence, covering tests run): 20 fixed,
   5 partly fixed (SEC-005, 017, 021, 022, 029), 5 open (SEC-011, 013, 019, 025, 027). All four
   round-1 High findings are fixed and covered by tests. None is accepted by an ADR.
2. **Desktop app review** (static; no Windows host): Tauri capabilities/explicit command list,
   CSP, asset scope, opener, deep links/events, inert updater, keyring/DPAPI token storage, log
   redaction, SQLite, crash reports, named-pipe DACL/remote-reject/first-instance/1 MiB frames,
   ADR-0013 voice strip, thumbnail upload, export/delete UX.
3. **Admin SPA review**: no XSS sinks (`dangerouslySetInnerHTML`/`innerHTML`/`eval` absent),
   backend-served CSP with `frame-ancestors 'none'` + `X-Frame-Options: DENY`, bearer tokens (no
   cookie CSRF surface), dev-fixture gate (`check-no-fixtures.mjs`), brand-asset copy (no path
   injection; follows symlinks, Info).
4. **Anti-cheat re-check**: still only WGC + WASAPI process loopback; no game memory access,
   injection, hooks or overlay; desktop adds only `RegisterHotKey`, toasts, a normal window,
   process spawn of the recorder and in-process remux. ADR-0012 fixed for players, **not for staff
   sockets (SEC-202)**. `docs/security/anti-cheat-analysis.md` §2a/§5/§6a updated with the exact
   list to confirm with Facepunch/EAC and CSL. **No EAC approval is claimed; nothing has been
   confirmed yet.**
5. **Supply chain**: root `cargo deny` all ok; root `cargo audit` 0 vulnerabilities (2 ignores);
   **desktop lockfile: 4 vulnerabilities + 4 unmaintained (SEC-203)**; `pnpm audit` clean for
   both apps.
6. **Privacy inventory** rewritten (22 rows, implemented retention, "after DELETE /v1/me"
   column): map name, highlights/match rows kept after deletion (F-32), crash reports, thumbnails,
   export contents and gaps.
7. **T2.9 in scope**: verifier (`FOR UPDATE SKIP LOCKED`, streamed hash, quarantine + audit) and
   hub revocation verified OK; gap SEC-209 (thumbnail survives quarantine).

New findings: 0 Critical, 0 High, **3 Medium** (SEC-201 voice in the Mix track reaches uploads;
SEC-202 live enemy info to staff observer sockets; SEC-203 desktop lockfile advisories, CI
root-only and non-blocking), 9 Low (SEC-204..212), 7 Info (SEC-213..219). Proposed release
blockers: SEC-201 and SEC-202 before a tournament pilot, SEC-203 before the first public build.

### Files created / modified
* Created `docs/reviews/security-2026-12-round2.md`
* Created `tests/integration/tests/security_round2.rs` (QA area, named for this review; 6 pinned
  controls + 1 ignored failing reproduction of SEC-206)
* Modified `docs/security/anti-cheat-analysis.md`, `docs/security/privacy-data-inventory.md`,
  `SECURITY.md`, this report. No product code modified.

### Tests performed + results
```
cargo fmt --all --check                                  -> ok
cargo clippy --workspace --all-targets -- -D warnings     -> Finished ... (exit 0)
cargo test --workspace --no-fail-fast                    -> exit 0; 53 result lines: 508 passed, 0 failed, 9 ignored
cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio -> Finished (ok)
services/api/tests/security_round1.rs : ok. 16 passed; 0 failed; 0 ignored
tests/integration/.../security_round1.rs: ok. 5 passed; 0 failed; 0 ignored (SEC-015/016 un-ignored)
tests/integration/.../security_round2.rs: ok. 6 passed; 0 failed; 1 ignored
  (--ignored: sec2_206_unc_or_device_clips_folder_is_rejected FAILS as expected:
   "\\\\attacker.example\\share\\clips" accepted as a clips folder)
services/api/tests/t29_backend.rs     : ok. 5 passed; 0 failed
services/api/tests/t28_backend.rs     : ok. 6 passed; 0 failed
services/api/tests/telemetry_realtime : ok. 17 passed; 0 failed
cargo deny check advisories licenses bans sources (root): advisories ok, bans ok, licenses ok, sources ok
cargo audit (root, 380 crates): 0 vulnerabilities (ignores RUSTSEC-2023-0071, RUSTSEC-2026-0459)
cargo audit (apps/desktop/src-tauri/Cargo.lock): 4 vulnerabilities, 4 unmaintained warnings
pnpm audit --prod / pnpm audit (desktop, admin): No known vulnerabilities found
```
Flaky test observed (not in my area): the first `cargo test --workspace` run failed
`csl-audio engine::tests::threaded_engine_runs_live_volume_and_stops` ("17 mix frames", threshold
20) while clippy/other suites loaded the machine; it passed alone (1.01 s) and in the full
`--no-fail-fast` re-run. It is a wall-clock-dependent assertion (Agent 03).

### Outstanding issues
* All round-2 findings are open (only docs/tests were in my area). SEC-011/013/019/025/027 from
  round 1 remain open; SEC-005/017/021/022/029 partly fixed.
* Windows-only controls (pipe DACL, Credential Manager, WGC/WASAPI handles, NSIS hooks) were
  reviewed statically only; a Windows run of the pipe/peer tests is still needed.
* External: Facepunch/EAC and CSL confirmations (anti-cheat analysis §6a, items 1-8) not started.

### Dependencies on other agents
* **Agent 01 (contracts)**: SEC-201 (Mix source description in the clip/track metadata so the
  uploader can fail closed), SEC-206 (`AppSettings::validate` rejects UNC/device/`\\?\` paths;
  un-ignore `sec2_206_*`), SEC-208 (export fields).
* **Agent 02 (capture)**: SEC-205 (check client PID / session), SEC-206 (recorder refuses paths
  outside the configured clips root), SEC-212 (remux drops unknown-handler audio tracks).
* **Agent 03 (audio)**: SEC-201 (with `include_voice_in_mix` the Mix track must be marked
  voice-bearing); de-flake `threaded_engine_runs_live_volume_and_stops`.
* **Agent 04 / 08**: SEC-218 (own-highlight timing residual; document or delay).
* **Agent 06 (cloud/uploader)**: SEC-017 and SEC-211 (https + expected-host check on part and
  thumbnail PUT URLs).
* **Agent 07 (desktop)**: SEC-201 (fail closed in `prepare_for_upload`), SEC-203 (`cargo update`
  rusqlite/libsqlite3-sys, time, quick-xml in the desktop lock), SEC-204 (step-up UI), SEC-205,
  SEC-206 (`settings_store` stops accepting `\\`), SEC-207 (Settings.tsx deletion copy), SEC-210
  (asset scope forbid old dirs), SEC-211 (`open_url` only `https:`), SEC-212, SEC-214
  (restrict `CSL_LOG` to own crates), SEC-215.
* **Agent 08 (backend)**: SEC-202 (staff get the player view until `RoundEnded`, or an explicit
  delayed caster role), SEC-204 (`DELETE /v1/me` requires a recent login), SEC-207 (anonymise
  `details.editor` in `clip.assign` audit rows; highlight/match row policy), SEC-208, SEC-209
  (quarantine deletes thumbnail + clears `has_thumbnail`; JPEG magic check on thumbnail
  complete), SEC-219; round-1 carry-over SEC-013, SEC-021.
* **Agent 09 (admin)**: SEC-213 (ADR for refresh-token custody / staff sign-in), SEC-215.
* **Agent 12 (QA)**: owns `tests/integration/tests/security_round2.rs` going forward; add the
  tests listed in the review §7.
* **Agent 13 (DevOps)**: SEC-203 (CI audits the desktop lock too, make the `security` job
  blocking, `cargo deny` incl. licenses), SEC-216 (guard that the updater stays inert until a
  pubkey and signing exist).
* **Lead / CSL**: ADR-0012 staff/caster policy (SEC-202); roster/match retention after deletion
  (SEC-207); correct the RUSTSEC-2026-0459 ignore rationale in `deny.toml`/`.cargo/audit.toml`;
  start the Facepunch/EAC and CSL confirmations in anti-cheat analysis §6a.

### Recommended next steps
1. Fix SEC-201 and SEC-202 before any tournament pilot, SEC-203 before the first public build;
   each owner adds the test listed in the review §7.
2. Run the Windows-only checks on a Windows host (pipe ACL/peer, Credential Manager, WGC/WASAPI
   handle rights).
3. Round 3 after these fixes and after the updater/signing work lands.

## 2026-12-07 — F-48 documentation update after T2.13a

### Tasks completed
* Verified against code (`d738d1f`) with file:line evidence: SEC-202, 204, 207, 208, 209, 219,
  013, 021. Result: fixed = 202, 208, 209, 219, 013; partly fixed = 204 (desktop has an error
  message only), 207 (roster/results retention pending CSL, F-46; desktop delete copy), 021
  (socket outlives the 15-min token; per-process caps; no desktop 429 backoff).
* Added "Status update 2026-12-07" to `docs/reviews/security-2026-12-round2.md` (original text
  untouched).
* Updated `docs/security/privacy-data-inventory.md`: highlight erasure, `clip.assign` editor
  anonymised, export v2 contents, kept data (telemetry 90 d; rosters/results no rule, F-46),
  WebSocket token no longer accepted in the URL, thumbnail checks.
* Updated `SECURITY.md` with an accurate open-findings summary.
* Updated `docs/security/anti-cheat-analysis.md` for ADR-0012a (staff get the player view). No EAC
  approval claim; formal confirmation is still an external dependency.

### Files modified
`docs/reviews/security-2026-12-round2.md`, `docs/security/privacy-data-inventory.md`,
`docs/security/anti-cheat-analysis.md`, `SECURITY.md`, `docs/agents/AGENT-11-security.md`.

### Tests performed
* `cargo test -p csl-api --test security_round1 --test security_round2 --test telemetry_realtime`:
  16 passed / 12 passed / 17 passed, 0 failed.
* `CSL_QA_VENV=/home/user/.moto-venv tools/qa/e2e.sh --strict`: 1 passed, "findings reproduced: 0".
* Documentation only; no code changed.

### Outstanding issues
* SEC-202 has no in-crate test with a staff socket; only the e2e covers it.
* Not re-checked this task (status as of 2026-12-06): SEC-201, 203, 205, 206, 210-218, 005, 017,
  019, 027, 029.
* Thumbnail check validates 11 header bytes only (type check, not content validation).

### Dependencies on other agents
* Agent 07: delete-account dialog copy (`apps/desktop/src/screens/Settings.tsx:1318`), re-sign-in
  flow on `reauth_required`, back off on WebSocket 429 with Retry-After, thumbnails >= 128 B with
  JFIF/Exif.
* Agent 08/12: add a staff-observer case to `telemetry_realtime.rs`.
* Lead/CSL: match roster/result retention (F-46); decision on sockets outliving the access token;
  caster view (new ADR) only if CSL wants it.

### Recommended next steps
Fix SEC-201 and SEC-203 (release blockers), then a round 3 after the desktop changes.

## 2026-12-07 — T3.1c security review round 3

### Tasks completed
* Verified each round-2 fix against the code at `bd37e77` (not the reports), with file:line
  evidence in `docs/reviews/security-2026-12-round3.md` §1.
  * **Fixed:** SEC-201 (designed path, end to end: recorder `sources` → desktop file-based gate,
    fail closed → server `contains_private_audio`), 202, 203, 204, 205 (static), 206/011, 208,
    209, 210, 211/017, 212, 214, 215 (both apps), 216, 219, 019.
  * **Partly fixed:** SEC-207 (CSL retention decision), SEC-021 (per process), SEC-027.
  * **Unchanged (Info):** SEC-213, 217, 218.
* `dev-loopback`: only csl-uploader's own `[dev-dependencies]` enables it, and
  `allow_loopback_http` is cfg-gated, so no release build can carry it. The desktop's own
  loopback branch needs an http API base, which release builds refuse.
* Reviewed the new surfaces:
  * `GET /v1/admin/stats/telemetry`;
  * the `sha256_verification` filter (bound enum, no injection);
  * m-8 bounded account deletion (no object lost on cancel);
  * shutdown goodbyes;
  * `auth_restored` (no loop; cross-account leak = SEC-302);
  * the NSIS and partner wording (no EAC/Facepunch claim);
  * the brand-art copy.
* New findings:
  * **SEC-301 Medium, pilot blocker:** Game audio falls back to system loopback, which captures
    Discord, but it is labelled Game only, so it passes every SEC-201 control with default
    settings.
  * **SEC-302 Low:** the upload queue is not bound to the account.
  * **SEC-303 Low:** a withdrawn voice opt-in does not stop uploads that are already queued.
  * **SEC-304 … SEC-313 Info.**
* SECURITY.md: threat-model rows and the open-findings summary updated.

### Files created/modified
* Created `docs/reviews/security-2026-12-round3.md`, `tests/integration/tests/security_round3.rs`.
* Modified `SECURITY.md`, this report.
* Commits `49f654b` (tests) and `9711d62` (review, SECURITY.md); this report is a separate commit.

### Tests performed
* `cargo fmt --all --check`: clean.
* `cargo clippy --workspace --all-targets -- -D warnings`: `Finished` (no warnings).
* `cargo test -p csl-integration-tests --test security_round3`: `ok. 5 passed; 0 failed; 1 ignored`.
  With `-- --ignored`: `sec3_313_*` FAILED as intended (reproduces SEC-313).
* `cargo test -p csl-integration-tests --test security_round2 --test security_round1`:
  `ok. 8 passed` / `ok. 5 passed`.
* `cargo test -p csl-api` (PG 16, `csl_test`): `security_round1` 16, `security_round2` 12,
  `telemetry_realtime` 18, `t215_backend` 12 and `t217_backend` 4 passed; 0 failed.
* `csl-capture` `peer::tests` 1 and `remux_fails_closed_*` 1 passed; `csl-uploader` `url_policy`
  5 and `e2e_f50` 7 passed.
* `cargo audit --no-fetch`: root lock 0 vulnerabilities; desktop lock 0 vulnerabilities, 4
  allowed unmaintained warnings.
* `check-updater-config.sh`: OK.

### Outstanding issues
* Windows-only behaviour (pipe peer checks, drive-type checks, the SEC-301 fallback, NSIS pages) is
  not verified at runtime: hardware checklist items 28–32 in round 3 §6.
* `cargo deny` and `pnpm audit` were not re-run (they need the network); CI runs them.
* `docs/security/privacy-data-inventory.md` row 13 should mention the system-loopback fallback
  (SEC-301). That file was outside this task's owned paths, so I will update it next round.

### Dependencies on other agents
* **Agent 03 (+02, 07): SEC-301.** Classify only `E_NOTIMPL`/`REGDB_E_CLASSNOTREG`/build check
  as Unsupported. Stamp system-loopback Game audio `{game, voice}` with a distinct `hdlr` name,
  or make the fallback opt-in, and show a UI warning.
* **Agent 07 (+06): SEC-302.** Bind queue items to the account; pause or cancel on sign-out,
  deletion and revocation. **SEC-303:** re-prepare or cancel queued voice uploads when the opt-in
  is turned off. **SEC-304:** wire `UrlPolicy::for_api(base, CSL_UPLOAD_HOSTS)`, then
  `auth_restored()` once SEC-302 is fixed. **SEC-312:** revoke the old family after re-login.
* **Agent 06: SEC-304.** `compile_error!` on `dev-loopback` in release; pin the R2 account host.
* **Agent 08:** SEC-305 (derive the voice flag from the file's `hdlr` names in the verifier),
  SEC-307 (coarsen per-server live counters), SEC-308 (hub `closing` flag).
* **Agent 09: SEC-306.** Align `mayContainVoice` with `AudioTrackInfo::may_contain`.
* **Agent 01: SEC-313.** A private role always counts; un-ignore the test.
* **Agent 03: SEC-309.** Keep the activation params alive on the timeout path.
* **Agents 07/09: SEC-310** (destination symlink in the brand copy).
* **Lead/owner/Agent 13: SEC-311.** Written CSL partner confirmation in the release checklist.

### Recommended next steps
Fix SEC-301 before any pilot, then run checklist items 28–32 on a Windows PC with EAC. Fix
SEC-302/303 before the first public build. Then do a short round-3 re-check of those three items.

## 2026-12-07 — T2.27 round-3 status update and privacy inventory

Base `fc382d4`. Commits: `aa1d7ee` (tests), `e0ea446` (inventory), `ba78f00` (review), and this
report.

### Tasks completed
1. **Re-verified against the code at `fc382d4`**, with file:line evidence in
   `docs/reviews/security-2026-12-round3.md`, "2026-12-07 status update":
   * SEC-301 recorder and audio: **fixed**. Only "not supported" errors change the route, the
     fallback is opt-in, and its frames are labelled `{Game, Voice}` / `Game (system loopback)`.
   * SEC-301 desktop UI: **open** (T2.24). No privacy impact today, because the fallback cannot be
     switched on from the app.
   * SEC-302, SEC-303, SEC-312, SEC-306, SEC-309 and SEC-313: **fixed**.
   * SEC-304: (a) **fixed**, (c) **mitigated**, (b) R2 wildcard **open**.
2. **New Info items:**
   * SEC-314: the refusal text blames "Voice in the mix" for a system-loopback clip, and there is
     no desktop `Game (system loopback)` gate test.
   * SEC-315: SEC-302 residuals. An `owner_unknown` item is adopted by whoever presses Resume, and
     `upload_local` outlives cancel and account deletion.
3. **Still open (listed in the review):** SEC-301 UI, 305, 307, 308, 310, 311, the R2 wildcard and
   the Windows hardware run (steps 28-35). Revised blocker proposal: the Windows run before the
   pilot; the toggle ships only with the warning.
4. **`docs/security/privacy-data-inventory.md`:**
   * Row 13 now describes the opt-in fallback, which is off by default and labelled and stripped
     as voice when on.
   * Row 14 and §3.1 no longer describe SEC-201 as an open gap.
   * New rows: 23, the desktop upload owner record (SEC-302); 24, the revoked old session
     (SEC-312); 25, the server's `contains_private_audio`, derived at read time from
     client-declared metadata (SEC-305 limit).
5. **`tests/integration/tests/security_round3.rs`:**
   * 7 new passing pins (SEC-301 ×4, SEC-302/303/312, SEC-306, SEC-309).
   * 3 new `#[ignore]` tests that reproduce the open items (SEC-301 desktop UI, SEC-304(b),
     SEC-310) and fail today.

### Files modified
* `tests/integration/tests/security_round3.rs`
* `docs/security/privacy-data-inventory.md`
* `docs/reviews/security-2026-12-round3.md`
* `docs/agents/AGENT-11-security.md`

### Tests performed
```
cargo fmt --all --check                                   # clean
cargo clippy --workspace --all-targets -- -D warnings     # Finished, no warnings
cargo test -p csl-integration-tests --test security_round3 --test security_round2
  # security_round2: ok. 8 passed; 0 failed
  # security_round3: ok. 13 passed; 0 failed; 3 ignored
cargo test -p csl-integration-tests --test security_round3 -- --ignored
  # 3 failed (SEC-301 UI, SEC-304b, SEC-310), as intended
cargo test -p csl-audio -p csl-capture -p csl-contracts --features csl-capture/dev-synthetic -- <SEC-301 filters>
  # csl-audio 7 passed; csl-capture 4 passed; csl-contracts 2 passed
(apps/desktop/src-tauri) cargo test --lib -- sec_302 sec_303 relogin_revokes revocation_of_a_replaced sec_211_uploader sec_201
  # ok. 8 passed; 0 failed
cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio   # exit 0
```
Not run: the desktop and admin TypeScript suites, and `cargo test --workspace` (this task
changed only one integration test file and docs). `target/` was deleted afterwards (root and
`apps/desktop/src-tauri`).

### Outstanding issues
* The pins for csl-audio, csl-capture and the desktop are source scans, because those crates are
  not dependencies of the integration package. The behaviour is tested in the owning crates.
* The Windows runtime of SEC-301, SEC-309, SEC-205 and SEC-206 is still unverified.

### Dependencies on other agents
* **Agent 07:**
  * SEC-301 UI (T2.24): the toggle with "captures every app's sound, including voice chat", and
    the warning for `system_loopback`/`unknown`. Then un-ignore `sec3_301_desktop_*`.
  * SEC-314: a fallback-specific refusal text, and a desktop `sec_301_*` gate test.
  * SEC-315: confirm before adopting `owner_unknown` items; delete `upload_local` on cancel,
    upload and account deletion.
* **Agents 06/07/13: SEC-304(b).** A build-time R2 account host instead of the wildcard. Then
  un-ignore `sec3_304_*`.
* **Agents 07/09: SEC-310.** Remove or `lstat` the destination before `writeFileSync`. Then
  un-ignore `sec3_310_*`.
* **Agent 08:** SEC-305, SEC-307 and SEC-308 (unchanged).
* **Lead:**
  * Mark SEC-PRIV done (inventory row 13 and the new rows 23-25).
  * Record SEC-314/315 in TASKS.md.
  * Adopt the revised blocker proposal.
  * SEC-311 is still a human item.

### Recommended next steps
1. Land T2.24 (the toggle and warning together).
2. Run Windows checklist steps 28-35 on hardware with EAC before the pilot.
3. Fix SEC-304(b) and SEC-310. Both are small.

## 2026-12-07 — T2.45 ADR-0017 design review (refresh retry window)

### Tasks completed
* Design review of ADR-0017 (derived successor tokens, the six window conditions, concurrency,
  interaction with reuse detection, audit, the same-network residual), against the code at
  `371f22d` (read-only). **Verdict: approve with required changes RC-1 … RC-10.** "Supersede"
  stays the fallback if the lead rejects RC-1.
* Main findings:
  * **D17-01, Medium.** The persistent `CSL_SECRET_KEY`-derived key, together with database
    history (WAL, replica, backups) and one old token, lets an attacker follow a family's chain
    silently. Fix RC-1: an ephemeral in-memory epoch key.
  * **D17-02, Medium.** Condition (c) is vacuous when proxy trust is misconfigured. Fix RC-3: arm
    the window only on a global unicast address outside the trusted proxies. RC-9: a runbook gate.
  * **D17-03, Low.** New condition (g): `A1` was never used. It shrinks the same-network residual
    to a millisecond race and makes the thief-first case revoke at once.
  * **D17-04, Low.** PostgreSQL's FOR UPDATE re-check returns a stale joined family row
    (reproduced on PostgreSQL 16 in a scratch database), and the successor is read without a
    lock. Fix RC-5.
  * **D17-05 … D17-11.** Erasure timing, audit volume, derivation encoding, bucketing realities,
    408 retries, BroadcastChannel keying, `no-store`.

### Files created/modified
* `docs/reviews/adr-0017-design-review-2026-12-07.md` (new).
* `SECURITY.md`: three threat-model rows for the planned window (residual, derivation secret,
  client IP).

### Tests performed + results
* PostgreSQL 16, scratch database `adr17_scratch` (dropped afterwards). Session A updated `t`
  and revoked `f` in one transaction and held it for 2 s. Session B ran
  `SELECT … FROM t JOIN f … FOR UPDATE OF t`. After the wait, B saw `used_at=1, nonce=42`
  (new `t`) and `revoked_at = NULL` (stale `f`). This confirms D17-04(i).
* `cargo fmt --all --check`: exit 0. This task changed only documentation. No code was changed,
  so clippy, the test suites and the Windows check were not run.

### Outstanding issues
* The SECURITY.md rows describe a **planned** control. Re-verify them against the implementation
  in the next audit round.

### Dependencies on other agents
* **Lead / Agent 01:** apply RC-1 … RC-10 to ADR-0017 in DECISIONS.md, or choose "supersede" with
  RC-2/3/5/6/9. Update the API.md row with the 30..=120 s range and the 408 retry.
* **Agent 08:** implement per the amended checklist, including the new tests (`access_used`,
  `not_armed`, `key_unavailable`, synchronous erasure, concurrent rotation/replay, audit once).
* **Agent 07 / Agent 09:** add 408 to the retry set. Agent 09 also keys the `BroadcastChannel` by
  SHA-256 of the refresh token and adds Web Locks, if the duplicated-tab case is to be covered.
* **Agent 13:** runbook gate for `CSL_REFRESH_GRACE_S` and the Cloudflare trusted-range
  configuration (RC-9).

### Recommended next steps
1. Lead decision on RC-1 (in-memory key ring, versus supersede).
2. Agent 08 implementation, then an Agent 11 code review of the PR against §7 of the review.
3. Separate ADR later: proof-of-possession refresh on the desktop (CNG/TPM key).

## 2026-12-07 — T2.51 ADR-0017 follow-up design check (lock order, erasure, details 1–7)

### Tasks completed
* Checked the amended ADR-0017 (T2.47, at `47d63c2`) against RC-1..RC-10 and PostgreSQL 16 READ
  COMMITTED behaviour.
* **Verdict:** approve for implementation, with required edits:
  * RE-1 (Low): the `prune` erasure must use `FOR UPDATE SKIP LOCKED`. As written it deadlocks
    with a replay, and in one ordering the aborted transaction is the reuse revocation.
  * RE-2 (Info): the (d) branch runs the family-wide erasure and commits. This restores RC-4:
    without it, a revocation can leave nonces armed in a revoked family until `prune`.
  * RE-3 (Info): text on the pre-existing cascade-delete deadlock, and a race-test matrix that
    includes logout, revoke-all and prune.
  * RE-4: implementation notes for checklist 3.
* Details (1)–(7) accepted. None weakens RC-1..RC-10 once RE-1 and RE-2 are applied.

### Files created/modified
* `docs/reviews/adr-0017-design-review-2026-12-07.md`: new section "T2.51 follow-up".
* `SECURITY.md`: the three ADR-0017 rows (reason codes, `SKIP LOCKED` erasure with holder-side
  erasure, the cost of (g), the legacy-proxy gap). Status stays "planned".

### Tests performed + results
* PostgreSQL 16.15, scratch database `csl_a11_t251`, created and dropped (`csl_test` untouched).
  Schema: init token tables plus ADR-0017 checklist 1 verbatim. Paths were psql scripts in the
  Decision 6 order.
* Forced interleavings:
  * T1 and T2 (replay vs rotation): no deadlock. Outcomes: replay then rotation, or
    `successor_used`.
  * T3 and T7 (replay vs logout): no deadlock and a fresh `revoked_at`, but armed rows were left
    behind.
  * T4 (replay vs plain prune): 40P01, with the replay as victim and the family left live.
  * T5 (rotation vs cascading family delete): 40P01, pre-existing.
  * T6 (self-FK cascade): clean.
  * T8 (literal RC-4): 40P01.
* Stress, 150 rounds per configuration, replay, rotation, logout and prune with 0–20 ms jitter:

  ```
  prune SKIP LOCKED, (d) rollback, R1 unused:        deadlocks=0  armed-in-revoked rounds=26
  prune SKIP LOCKED, (d) rollback, R1 used+armed:    deadlocks=0  armed-in-revoked rounds=41
  prune SKIP LOCKED, (d) erase+commit, R1 unused:    deadlocks=0  armed-in-revoked rounds=0
  prune SKIP LOCKED, (d) erase+commit, R1 used+armed: deadlocks=0 armed-in-revoked rounds=0
  prune plain,       (d) rollback, R1 used+armed:    deadlocks=23 armed-in-revoked rounds=20
  ```

* `cargo fmt --all --check`: exit 0. Documentation only; no code changed,
  so clippy, the test suites and the Windows check were not run.

### Outstanding issues
* RE-1..RE-3 are not yet in DECISIONS.md.
* The SECURITY.md rows still describe a planned control.

### Dependencies on other agents
* **Lead / Agent 01:** apply RE-1, RE-2 and RE-3 to ADR-0017 (exact text in the review section).
* **Agent 08:** implement with RE-1..RE-4, including the logout-during-replay erasure test and
  the five-path race matrix.

### Recommended next steps
1. Lead applies RE-1..RE-3; Agent 08 implements.
2. Agent 11 reviews the implementation PR against RC-1..RC-10 and RE-1..RE-4, and re-verifies the
   SECURITY.md rows.

## 2026-12-07 — T2.57 ADR-0017 implementation review (Agent 08, T2.55)

### Tasks completed
* Merged `worktree-agent-acd8f6cfb064fc2a5` (`0de94dd`..`10f940a`) `--no-ff` onto the
  integration branch at `337d94a` (merge `da46929`, no conflicts). Reviewed it against ADR-0017
  (amended, RE-1..RE-4) and my §7 checklist.
* **Verdict: approve to merge.** No fix is required before merge. Conformance table, findings
  I-01..I-06 and the mutation results are in the review section.
  * I-01 (Low, test adequacy): the RC-5 (b) share lock has no deterministic test.
  * I-02 (Info): the key lifetime can reach about 3G in an idle process, not 2G.
  * I-03..I-06 (Info): the clamp committed in the (d) branch, zeroization of temporaries,
    counters only on the prune tick, and origin reachability under legacy proxy trust.
* SECURITY.md: the three ADR-0017 rows now say "implemented (T2.55), default off", re-verified
  against the code.

### Files created/modified
* `docs/reviews/adr-0017-design-review-2026-12-07.md`: new section "T2.57 implementation review".
* `SECURITY.md`: the three ADR-0017 rows.
* This report.

### Tests performed + results
* `cargo test -p csl-api --test t255_refresh_window`: `test result: ok. 29 passed; 0 failed`.
* `cargo test -p csl-api` (all targets, PostgreSQL 16, no S3 emulator): 261 passed, 0 failed,
  1 ignored.
* `cargo fmt --all --check` exit 0. `cargo clippy -p csl-api --all-targets -- -D warnings` clean.
  `cargo deny check`: `advisories ok, bans ok, licenses ok, sources ok`.
* Throwaway tests (not committed), 9 passed. They cover:
  * replay after logout and after revoke-all;
  * a replay from another bucket, then from the right one;
  * v4-mapped addresses, public and private;
  * a deterministic rotation-vs-replay order;
  * 12 concurrent replays;
  * a forged epoch after a restart;
  * concurrent first use from two buckets;
  * the key ring's hold time.
* Mutations M1, M2, M3, M6, M7, M8, M9: all caught. M1 is caught only incidentally by the
  agent's suite (I-01).
* Not run: the Windows check and the pnpm suites (no desktop, admin or capture code changed),
  and the S3-emulator tests.

### Outstanding issues
* I-01: no deterministic test for the RC-5 (b) share lock.
* I-02: the key-lifetime text says 2G; the worst case is about 3G.

### Dependencies on other agents
* **Agent 08:** add the deterministic T1/T2 rotation-vs-replay test (I-01, sketch in the review).
  Optionally tighten the key ring (I-02).
* **Lead / Agent 01:** optionally amend ADR-0017 Decision 3 ("gone after 2G" to "about 3G when
  idle") unless I-02 is fixed. Apply Agent 08's API.md text, and note there that with the window
  off every reuse is `outside_window`.
* **Agent 13:** runbook gate (Agent 08's text) plus two items:
  * the API port must be reachable only through the proxy (Caddy and Fly too, I-06);
  * prune must stay enabled while the window is on (I-05).

### Recommended next steps
1. Lead merges `worktree-agent-acd8f6cfb064fc2a5` and this branch (or this branch alone: it
   contains that merge).
2. Agent 08 adds the I-01 test in its next backend task.
3. Keep `CSL_REFRESH_GRACE_S=0` until Agent 13's gate has passed for the deployment.

## 2026-12-07 — T2.68 ADR-0018 design review (running more than one API instance)

### Tasks completed
* Independent design review of ADR-0018 (Proposed, T2.62), checked against the code at
  `53922be`. Under `services/` this is identical to the ADR's `b8f0cb1`. Read in full: ADR-0018,
  ADR-0010/0012/0012a/0016/0017 and SECURITY.md.
* Checked every inventory row and file:line claim against `services/api/src`. All are accurate
  except one off-by-one (`main.rs:186` is now `:187`). A search for statics, `LazyLock`,
  mutexes, atomics and spawns found no missed in-process state. There is no cache of tokens,
  roles, secrets or credentials. Missing from the table: config and `CSL_SECRET_KEY`
  consistency, wall-clock use in security comparisons, the F-45 timer, and the socket
  `staff`/`family` captured at upgrade.
* Read sqlx-postgres 0.8.6 `PgListener::try_recv` to check the catch-up trigger the ADR relies
  on.
* Scratch PostgreSQL 16 checks:
  * a role with no grants can `NOTIFY`, `LISTEN` and squat the leader lock;
  * session advisory locks are re-entrant;
  * the payload limit is 8,000 bytes, and an `rf` with 150 ids is 5,915 bytes;
  * the ADR's `rf` predicate misses deleted families;
  * an in-statement `pg_locks` fence works;
  * the TCP keepalive GUCs are user-settable.
* **Verdict: approve with required changes RC-1..RC-6.** 15 findings: 0 High, 4 Medium, 6 Low,
  5 Info.
  * RC-1 (D18-01, Medium): the `rf` handler and catch-up must fail closed. Account deletion
    cascades away the family row right after revoking it, so the ADR's handler closes nothing.
  * RC-2 (D18-02, Medium): send `rf` inside the revoking transaction, and keep the direct local
    `hub.revoke_families` after the commit.
  * RC-3 (D18-03, Medium): a listener heartbeat. A half-open `LISTEN` connection is never
    detected, and `try_recv` returns `Err` (not `None`) for resets and terminated backends.
  * RC-4 (D18-04, Medium): leadership.
    * Overlap is possible, so the ADR must say so.
    * Fenced writes must check lock ownership in-statement, on a non-reconnecting
      `PgConnection`.
    * A lease check before each leader action.
    * Add `tcp_user_timeout`.
    * The 25 s/40 s bounds hold only on direct connections, not behind the Fly, Neon or
      Supabase proxies.
    * Re-entrancy: release by close or `pg_advisory_unlock_all`.
  * RC-5 (D18-05/07, Low): the trust boundary is `CONNECT`, not "reads the whole database".
    * `REVOKE CONNECT … FROM PUBLIC` and a dedicated role become a phase-3 prerequisite.
    * A maintenance-liveness alert covers lock squatting and wedged leaders (GDPR jobs, the
      ADR-0017 erasure backstop).
  * RC-6 (D18-06, Low): state the three-tier revocation bound. In `postgres` mode,
    `CSL_WS_REVALIDATE_S > 60` is a startup error.
  * RE-1..RE-8 are recommendations:
    * drop `u` from `hl`/`cq`;
    * age bounds on hints;
    * `single` mode also holds the role locks, and the mode switch happens at N = 1;
    * guard and probe details;
    * a config fingerprint;
    * close sockets when the bus is down;
    * aggregate monitoring fields and SEC-307/key-ring tests;
    * correctness notes for Agent 08.
* Agreed without change: Decision 3 (no shared rate-limit store for N ≤ 3; user-code math
  reproduced, about 2.1·10⁻⁷), Decision 6 (ADR-0017 key ring per instance; nothing persists key
  material), the 7,000-byte cap, maintenance concurrency safety (every job checked), and the
  default `single` mode with only one idle connection added.

### Files created/modified
* `docs/reviews/adr-0018-design-review-2026-12-07.md` (new). It follows the ADR-0017 review
  format (`adr-0017-design-review-2026-12-07.md`), as the lead asked, rather than a
  `security-*.md` name.
* This report.
* DECISIONS.md, SECURITY.md and code are not edited. Agent 01 applies the RCs. SECURITY.md's
  "Revoked sessions" row gets the bound at the implementation review.

### Tests performed + results
* Design review only; no code changed. The scratch-database checks are in §11 of the review;
  the database and role were dropped afterwards.
* `git diff --check`: clean.
* `cargo fmt --all --check`: exit 0. Not otherwise affected: docs only.

### Outstanding issues
* ADR-0018 stays Proposed until RC-1..RC-6 are applied.
* I review the implementation PRs (phases 1–2) against the checklist in §12 of the review.

### Dependencies on other agents
* **Agent 01:** apply RC-1..RC-6 to ADR-0018 (edits in §9 of the review). Optionally adopt
  RE-1..RE-8.
* **Agent 08:** at implementation, follow the RC wording and the §12 checklist. The D18-15 notes
  cover:
  * `received_at` for the engine feed;
  * outbox insert order and the catch-up margin;
  * catch-up on the FIFO task;
  * highlight catch-up including `delivered`.
* **Agent 12:** the two-instance harness gains these tests:
  * account deletion (RC-1);
  * a rolled-back revocation sends nothing (RC-2);
  * a frozen-listener TCP relay (RC-3);
  * the leader-overlap fenced-write test (RC-4).
* **Agent 13:**
  * a direct session endpoint per platform, or matching proxy keepalives (RC-4);
  * the dedicated role and `REVOKE CONNECT … FROM PUBLIC` as a phase-3 gate (RC-5);
  * a maintenance-liveness alert (RC-5);
  * the mode switch at N = 1 (RE-3).
* **Agent 10:** measure the `Goodbye` p99 and the failover time on a direct connection.

### Recommended next steps
1. The lead decides on the RCs. Agent 01 amends ADR-0018. I do a short follow-up check, as T2.51
   did for ADR-0017.
2. Implementation in phases 0–2 with the §12 checklist. Keep "exactly ONE machine" in the deploy
   files until phase 3.

## 2026-12-07 — T2.70 ADR-0018 confirmation review (after Agent 01's T2.69 amendment)

### Tasks completed
* Confirmation review of the amended ADR-0018 (DECISIONS.md at `4a03b7a`, amendment `6876125`)
  against my T2.68 review and Agent 01's T2.69 report section. Recorded as an addendum in
  `docs/reviews/adr-0018-design-review-2026-12-07.md` (sections A.0–A.8).
* **Verdict: approve with required changes RE-9..RE-12.**
* RC-1..RC-6: each is applied correctly and completely. The ADR text I relied on is quoted in A.1.
* RE-1..RE-8: handled as intended (A.2). I accept the partial decline of RE-6. I verified in
  `realtime.rs:238-317` that a socket on an instance that cannot reach the database can only
  `Ping` and receives nothing. The adopted part's condition is too weak, though (RE-10).
* Agent 01's five choices, all accepted (A.3):
  * `s` dropped from `in`;
  * `cq` sent in the quarantine transaction with no catch-up (the server state and the desktop's
    409 path are authoritative);
  * a logged `maintenance_runs` table;
  * the two-column fingerprint;
  * the 60 s margin (revocation catch-up has no time window).
* `key_check` = `HMAC-SHA256(K, "csl-kcv|v1")[0..8]`, where `K` is the raw 32-byte
  `CSL_SECRET_KEY` (`config.rs:659-673` accepts only exactly 32 bytes):
  * The output is a PRF value over a fixed label, so it does not leak the key.
  * It gives no help to brute force (2^256). The SecretBox ciphertexts in `game_servers` are
    already a stronger oracle for the same key.
  * It is not a forgery vector: CSRF uses the derived key `SHA-256("csl-csrf-key|v1" ‖ K)`, and
    nothing accepts `HMAC(K, ·)`.
* New findings D18-16..D18-23 (A.5): 1 Medium, 3 Low, 4 Info.
  * **D18-16 (Medium) → RE-9.** In `postgres` mode the facts now commit a `NOTIFY`. PostgreSQL
    aborts such commits when the notification queue is full. A `CONNECT`-only role can fill the
    queue by pinning it (a `LISTEN` inside a long transaction) and flooding: measured about
    3·10^5 notifications/s, about 4 min to 8 GB. Revocation (including the reuse/theft branch),
    quarantine, highlights and ingest would then fail, and the engine leader would churn. Fix:
    re-run once without notifications on SQLSTATE `54000`, plus alert and runbook changes.
  * **D18-17 (Low) → RE-10.** Queue overflow forces a reconnect, and the `hb` echo can be
    starved, so a 100 k burst or a cluster-wide bus fault turns every instance 503. The RE-6
    `Goodbye` condition fires cluster-wide. Fix: handle `hb` inline; overflow does not
    reconnect; readiness and `Goodbye` only when another instance's `echo_at` is fresh;
    hysteresis.
  * **D18-18 (Low) → RE-11.** The fence predicate on `ON CONFLICT DO UPDATE … WHERE` leaves the
    insert path unfenced (verified). Fix: write every fenced upsert as `INSERT … SELECT … WHERE
    <pred> ON CONFLICT …`.
  * **D18-19 (Low) → RE-12.** A handler's database error drops the message. Fix: it counts as a
    loss and triggers catch-up.
  * Info: the `postgres`-mode `CSLSINGL` false positive (verified, RE-13); clock domains and the
    `bigint` ms horizons (RE-14); the outbox outlives the processed set (RE-15); "leader
    present" must exclude squatters, and the F-77 reaper is missing from Decision 5 (checked: safe
    concurrently) (RE-16); `config_fp` never covers secrets (RE-17).

### Files created/modified
* `docs/reviews/adr-0018-design-review-2026-12-07.md`: addendum A.0–A.8 appended.
* `docs/agents/AGENT-11-security.md`: this section.
* Not changed: DECISIONS.md, code, SECURITY.md.

### Tests performed + results
* Scratch PostgreSQL 16.15 database `csl_a11_t270` and role `a11_t270_connect_only` (no grants),
  both dropped afterwards (`SELECT count(*)` = 0 for both):
  * Key split: `classid` 1129532492, `CSLLDENG` `objid` 1145392711, `CSLLDMNT` `objid`
    1145917012, `objsubid` 1. Matches `pg_locks`.
  * Fence form `INSERT … SELECT … WHERE pred ON CONFLICT DO UPDATE`: non-holder `INSERT 0 0`
    for an existing and for a new key; holder `INSERT 0 1` for both.
  * Fence form `INSERT … VALUES … ON CONFLICT DO UPDATE … WHERE pred`: non-holder `INSERT 0 0`
    for an existing key but `INSERT 0 1` for a new key.
  * Stats singleton and highlight `ON CONFLICT DO NOTHING`: non-holder 0, holder 1.
  * Re-entrancy: after one unlock `still_held = 1`; after `pg_advisory_unlock_all()` 0.
  * `CSLSINGL` take-and-release: concurrent `pg_try_advisory_lock` = `f` (false positive).
    Shared variant `t`. The `pg_locks` existence check is `t` without taking the lock.
  * `NOTIFY` flood by the no-grant role: 100,000 in 0.42 s; 1,000,000 in 3.27 s. With a pinning
    listener, queue usage was 0.0149 after 1.1 M, and `pg_notify/` held about 110 MB per 1 M.
    Without a pinning listener, usage stayed at 0.
* `cargo fmt --all --check`: clean (no output). This is a docs-only change, so clippy, tests,
  the Windows check and pnpm are unaffected and were not run.

### Commits
* `bce4135` security: ADR-0018 confirmation review of T2.69 amendment (T2.70)
* (this section) security: T2.70 report section

### Outstanding issues
* ADR-0018 stays Proposed. I approve it once RE-9..RE-12 are in the text. A short re-check of
  those four edits is enough, with no full re-review.
* No EAC relevance: server-side only.

### Dependencies on other agents
* **Agent 01:**
  * apply RE-9..RE-12 to ADR-0018 (A.6);
  * optionally RE-13..RE-17 (A.7);
  * add the F-77 reaper to the Decision 5 table and change Agent 08 task 15's "three jobs" to
    four.
* **Lead:** decide on ADR-0018 after the RE-9..RE-12 edits.
* **Agent 08 (at implementation):**
  * the `54000` re-run helper for every `NOTIFY`-carrying transaction;
  * the fenced upsert form;
  * `bigint` ms horizons;
  * review §12 items 8–11.
* **Agent 12:**
  * a test-only deferred trigger that raises `54000` at commit;
  * the spoofed 100 k burst and the all-listeners-blocked readiness tests (RE-10).
* **Agent 13:**
  * queue-usage alert at > 1 % and on sustained growth;
  * runbook step to terminate the PID that PostgreSQL logs as blocking cleanup;
  * database volume or disk alert for the 8 GB `pg_notify/` worst case.

### Recommended next steps
1. Agent 01 applies RE-9..RE-12, and I confirm those edits in a short check.
2. Lead approves. Phase 0 (`single` unchanged) can start in parallel, because none of the new
   changes touches phase 0.

## 2026-12-07 — T2.73 ADR-0018 re-check (after Agent 01's T2.72 amendment)

### Tasks completed
* I re-checked ADR-0018 (DECISIONS.md at `2c5f9bd`, amendment `60c75db`) against my T2.70
  addendum A and Agent 01's T2.72 report section. The result is recorded as addendum B
  (B.0–B.8) in `docs/reviews/adr-0018-design-review-2026-12-07.md`.
* **Verdict: approve with required changes RE-18..RE-20 (all Low).**
* RE-9..RE-12 are applied correctly (B.1):
  * RE-9: the `54000` re-run without notifications covers all three revocation sites
    (including refresh reuse), quarantine, the highlight insert and ingest, and the engine
    leader does not demote.
  * RE-10: readiness and `Goodbye` react only to a local fault, with hysteresis.
  * RE-11: the fenced form `INSERT … SELECT … WHERE <pred> ON CONFLICT`, with tests for an
    existing and a new key.
  * RE-12: a handler's database error counts as a loss and runs catch-up.
* RE-13..RE-17 are applied (B.3).
* Agent 01's extra choices (B.2):
  * Two heartbeat statements: right about `54000`. But the `hb` `NOTIFY` is a durable commit
    (40 B of WAL, measured) on the leader session, and a timeout there demotes. A WAL or standby
    stall of more than 3 s would demote every leader at once → **RE-19**.
  * A failed `hb` send runs catch-up: accepted. At N = 3 the estimated extra load is about 6
    statements/s for the whole cluster. Step 3 measured 40 ms per query with today's indexes and
    0.5 ms with a partial index. The engine replay reads about 8,000 rows/s → recommended
    RE-22/RE-23.
  * `t_lost` advanced to the start of the last completed catch-up: it cannot skip a revocation,
    because step 1 has no time window. The windowed steps are safe if the start time is read
    before step 1 and `t_lost` advances only after every step succeeds (checklist item 14).
  * Engine replay on every catch-up: idempotent (dedupe ring, frontier, deterministic id,
    `ON CONFLICT DO NOTHING`). But it cannot recover events behind the frontier (wall clock
    − 7 s), and it inflates `EngineStats` → recommended RE-22.
  * Queue usage in ppm and `maintenance_since`: agreed.
* New findings D18-24..D18-30 (B.5): 3 Low, 4 Info.
  * **D18-24 → RE-18.** When the queue drains, a fact committed without its notification is
    missed by instances whose own `hb` sends then succeed. Agent 12 test 11 cannot pass as
    written, because a constraint trigger never fires on the autocommit `hb`. Fix: a `c` flag
    on `hb` after a `54000` re-run.
  * **D18-25 → RE-19.** Send `hb` in its own transaction with `synchronous_commit = off` and
    `lock_timeout`. Any SQL error there is a failed send, and only the lease statement decides
    leadership.
  * **D18-26 → RE-20.** A full queue makes the startup probe fail, so no instance can restart.
    Fix: a `54000` on the probe does not fail startup; the instance retries the probe in the
    background.
  * Info: pending-loss `t_lost` semantics (RE-21); gap-free engine feed from the outbox and
    replay kept out of the counters (RE-22); catch-up indexes (RE-23); halving the doubled work
    under a full queue (RE-24, optional).

### Files created/modified
* `docs/reviews/adr-0018-design-review-2026-12-07.md`: addendum B appended.
* `docs/agents/AGENT-11-security.md`: this section.
* Not changed: DECISIONS.md, code, SECURITY.md.

### Tests performed + results
* Scratch PostgreSQL 16.15 database `csl_a11_t273`, dropped afterwards
  (`SELECT count(*) FROM pg_database WHERE datname = 'csl_a11_t273'` → 0):
  * WAL written: autocommit `SELECT pg_notify(…)` 40 bytes; `SELECT clock_timestamp()` 0.
  * An `hb` transaction with `SET LOCAL synchronous_commit = off` and `lock_timeout = '1s'` was
    delivered to a listener on another session.
  * Notify commit lock: a 2 M-notification commit held it 272 ms; 10 M held it 409 ms (826 MB
    of backend memory, 10.3 s to queue). With 12 concurrent 2 M sessions, the worst `hb`
    latency was 336 ms.
  * Test-only deferred `54000` trigger: `COMMIT` fails with the error; the listener got nothing;
    the fact rolled back (`revoked = false`). The re-run on the same connection committed
    (`revoked = true`).
  * RE-11 with the ADR's exact predicate (`unnest` batch with an existing and a new key, plus
    the singleton stats row): non-holder 0/0 both times, holder 2/1.
  * Step 3 on 1.2 M highlight rows: 40.1 ms and 4,869 buffers read with today's indexes; 0.48 ms
    and 300 buffers with `(created_at) WHERE status IN ('detected','delivered')`.
* `cargo fmt --all --check`: clean (no output). This is a docs-only change, so clippy, tests,
  the Windows check and pnpm are unaffected and were not run.

### Commits
* `2e4335e` security: ADR-0018 re-check of T2.72 amendment (T2.73)
* (this section) security: T2.73 report section

### Outstanding issues
* ADR-0018 stays Proposed. I approve it once RE-18..RE-20 are in the text. A one-line
  confirmation of those three edits is enough.
* No EAC relevance: server-side only.

### Dependencies on other agents
* **Agent 01:** apply RE-18..RE-20 to ADR-0018 (B.6); optionally RE-21..RE-24 (B.7).
* **Lead:** decide on ADR-0018 after those edits.
* **Agent 08 (at implementation):**
  * the `hb` transaction settings and the demotion rule (RE-19);
  * the `c` flag (RE-18);
  * the `54000` handling of the startup probe (RE-20);
  * the catch-up indexes (RE-23);
  * checklist items 12–16 (B.8).
* **Agent 12:** test 11 in two variants: the trigger on A's fact transactions only, and the
  trigger also on `hb` (RE-18).
* **Agent 13:** runbook note that during a full-queue incident new instances start without the
  probe (RE-20).

### Recommended next steps
1. Agent 01 applies RE-18..RE-20, and I confirm. The lead then decides.
2. Phase 0 (`single` unchanged) can proceed in parallel; none of these changes touches it.

## 2026-12-07 — T2.94 ADR-0018 phase 0/1a implementation review (Agent 08, T2.86 and T2.89)

### Tasks completed
* I reviewed the merged ADR-0018 phase 0 (T2.86) and phase 1a (T2.89, Agent 08 tasks 4–7) at
  `451ad00` against my design review §12 items 1–16 (with A.8 and B.8) and the T2.87
  amendment. I verified Agent 08's report claims against the code. Phase 1b was not reviewed.
* Review: `docs/reviews/review-2026-12-07-adr0018-phase0-1a.md` (findings R94-01..R94-14, the
  §12 checklist, my position on each of Agent 08's 12 ambiguities, and the specific checks).
* **Verdict:**
  * Phase 0 is accepted.
  * Phase 1a is accepted with fixes. Phase 1b may proceed now.
  * Phase 1a may proceed to phase 2 after R94-01..R94-05 are fixed: the two `#[ignore]`d tests
    un-ignored and green, and `adr0018_phase1a` passing 10 runs in a row.
  * R94-06 is fixed together with the first 1b producer.
* Findings: no blocker, 2 major, 6 minor, 6 nit.
  * **R94-01 (major):** a handler error captures `t_lost` when the handler fails, not when the
    message was received. After more than 60 s in the FIFO queue, for example with a slow main
    pool while echoes continue, a failed `in` or `hl` is never delivered. Demonstrated.
  * **R94-02 (major):** once readiness is latched at 503 it ignores condition 2. When the
    healthy peer goes away, no instance is ready. Demonstrated.
  * Minor:
    * R94-03: releasing the latch also waits for no pending loss, which a flood can keep set.
    * R94-04: failed listener reconnects report no loss, so catch-up does not poll.
    * R94-05: flaky test, 1 failure in 10 runs; the racy "run finished" predicate is used in
      five tests.
    * R94-06: an encoder error aborts the fact transaction.
    * R94-07: the connection budget in the report is +3, the ADR's is +2; phase 2 must not start
      the guard in `postgres` mode.
    * R94-08: shutdown leaks (the probe task and an `Arc` cycle).
  * Nits R94-09..R94-14:
    * R94-09: accept any `c >= 1`.
    * R94-10: stale `hb` registrations after a reconnect.
    * R94-11: catch-up step 3 repeats deliveries.
    * R94-12: commit-helper details and test gaps.
    * R94-13: the `cfg(debug_assertions)` gate is adequate.
    * R94-14: the degraded log and readiness depend on who polls; Caddy and compose poll
      `/health`.
* Checked and correct:
  * the `54000` commit helper: re-run once, same connection, no notifications, flag only after
    the commit, other errors not re-run;
  * `Ok(None)` and `Err` are losses; overflow does not reconnect;
  * `hb` is handled inline before the queues;
  * echo registration before `COMMIT`, and the first `hb` waits for the listener;
  * the `hb` transaction (RE-19), and the RE-18 generation counters;
  * RE-21 `t_lost`/`S` semantics, step 1 fails closed, step 2 bound cutoff (index used), step 3
    in ms;
  * `single` opens no connection besides the guard, and `postgres` still refuses in `serve`;
  * `unsafe` is forbidden crate-wide; the two `expect`s carry `INVARIANT` comments.
* Open point 8 (flagged `hb` delayed more than 55 s): I proposed `c` carrying the seconds since
  the first un-announced re-run. Receivers then widen their window by that much. This needs
  R94-09 and a one-line ADR amendment; the decision stays with phase 2.

### Files created/modified
* Created: `docs/reviews/review-2026-12-07-adr0018-phase0-1a.md`.
* Created: `services/api/tests/adr0018_review_t294.rs`, with two `#[ignore]`d demonstration
  tests (`R94-01`, `R94-02`). This is outside my owned paths, as the T2.94 task allows; it is a
  separate file so it does not conflict with Agent 08's 1b edits.
* Modified: this report.
* No production code changed.

### Tests performed + results
* `cargo test -p csl-api --test adr0018_phase1a`, 10 runs: 9 × `ok. 29 passed; 0 failed`. Run 3
  gave `FAILED. 28 passed; 1 failed` (`two_losses_within_the_interval_give_one_run`, index out
  of bounds at line 1721) → R94-05.
* `cargo test -p csl-api --test adr0018_phase0`: `ok. 11 passed; 0 failed`.
* `cargo test -p csl-api --lib cluster`: `ok. 9 passed`.
* `cargo test -p csl-api --test cli`: `ok. 6 passed`.
* `cargo test -p csl-api --test adr0018_review_t294 -- --ignored`: `FAILED. 0 passed; 2 failed`.
  This is expected: both tests fail at their requirement assertions. The R94-01 controls
  (short queueing, with and without a failure) passed.
* Without `--ignored`: `ok. 0 passed; 0 failed; 2 ignored`.
* `cargo fmt --all --check`: clean. `cargo clippy -p csl-api --all-targets -- -D warnings`:
  clean.
* The Windows check and pnpm were not run: no desktop, admin or Windows-crate code changed.

### Commits
* `4abea2e` review: ADR-0018 phase 0/1a implementation review
* (this section) security: T2.94 report section

### Outstanding issues
* R94-01..R94-14 are open (Agent 08).
* Open point 8 is still to be decided in the phase-2 review.
* SECURITY.md "Revoked sessions" row: I carry the Decision 2 revocation bound into it once
  phase 1b wires `rf`; nothing is pushed across instances yet.

### Dependencies on other agents
* **Agent 08:**
  * Before phase 2: fix R94-01..R94-05 and remove the `#[ignore]`s.
  * With the first 1b producer: fix R94-06.
  * In phase 2: R94-07 (no `Guard` in `postgres` mode; run `single_instance_live` on the leader
    session; gate `sink.flush()`).
  * Before phase 3: R94-08..R94-14.
  * In task 10: write `resolved` in the `match_id` fixup, or add `event_matches` to the outbox
    (ambiguity 7).
* **Agent 01:** if the lead adopts the open-point-8 proposal, amend `c` (`c` ≥ 1 = seconds since
  the first un-announced commit). API.md note for the 503 body "cluster bus unavailable".
* **Agent 13:** use the ADR's connection budget (`postgres` mode: pool + 2), not the report's
  +3. For N > 1, Caddy's `health_uri` and the compose health check must use `/health/ready`
  (R94-14).
* **Lead:** gate phase 2's removal of the `serve` refusal on R94-01..R94-05.

### Recommended next steps
1. Agent 08 fixes R94-01..R94-05, with the two demonstration tests green and 10 consecutive green
   runs of `adr0018_phase1a`. I re-check those fixes before phase 2 removes the `serve` refusal.
2. Phase 1b proceeds in parallel, with R94-06 in its first producer.
3. Phase-2 review: §12 items 3, 5, 8 (demotion), 10 and 15 (call sites), and open point 8.

## 2026-12-07 — T2.97 ADR-0018 phase 1b implementation review (T2.93) and the R94 fixes (T2.95)

### Tasks completed
* Reviewed phase 1b against the code at `a02e5f9`, not against the reports:
  * `cluster/txn.rs`;
  * the producers: `revoke_family`, `revoke_user_families`, the refresh-reuse branch, the
    verifier quarantine transaction, and `persist_batch`/`ingest` with the outbox row and `in`;
  * the `rf`/`cq`/`hl`/`in` handlers;
  * migration `20261220100001`;
  * the listener-outage `Goodbye`;
  * `tests/adr0018_phase1b.rs`.
* Reviewed the T2.95 fixes for R94-01..05, 09, 10, 12 and 14, and judged whether their tests
  guard the fixes by reverting each fix locally (never committed).
* Report: `docs/reviews/review-2026-12-07-adr0018-phase1b.md`, with findings R97-01..R97-07, the
  R94 status table, the §12 checklist for phase 1 and the verdict.
* Verdict:
  * Phase 1b is accepted with one blocker. R97-01: `Bus::transact_owned` is not cancel-safe; a
    request cut by the timeout or a disconnect leaks its open transaction into the pool. This
    is `single` mode too, on `main`.
  * Every R94 major is closed. R94-12 is only partially closed (R97-02).
  * Phase 1 is functionally complete. Phase 2 may start. R97-01 must be fixed before the next
    release. Lifting the `serve` refusal must wait for R97-01 and R97-02.

### Files created/modified
* Created: `docs/reviews/review-2026-12-07-adr0018-phase1b.md`.
* Created: `services/api/tests/adr0018_review_t297.rs`, with:
  * `r97_01_a_cancelled_transact_owned_body_never_commits` (`#[ignore]`, R97-01);
  * `r97_01_a_logout_cut_by_the_request_timeout_leaves_no_open_transaction` (`#[ignore]`,
    R97-01);
  * `r97_02_transact_owned_does_not_rerun_a_body_that_sent_nothing` (`#[ignore]`, R97-02);
  * the passing guard `r94_10_stale_registrations_do_not_kill_the_fresh_listener`.
* Modified: this file. No production code was changed.

### Tests performed
* `cargo test -p csl-api --test adr0018_phase1b`, 5 runs: `ok. 23 passed; 0 failed` each.
* `cargo test -p csl-api --test adr0018_review_t294`, 3 runs: `ok. 5 passed; 0 failed` each
  (about 66.7 s).
* `cargo test -p csl-api --test adr0018_phase1a`, 5 runs: `ok. 29 passed; 0 failed` each.
* `cargo test -p csl-api --test adr0018_review_t297`, 3 runs: `ok. 1 passed; 0 failed; 3 ignored`.
  With `--include-ignored`: `1 passed; 3 failed`. This is expected: the demonstrations fail at
  their requirement assertions, and the `pool.begin()` control inside R97-01 passes.
* Reverts (local only):
  * R94-01: the scaled test failed 2 of 2.
  * R94-03: its test failed 2 of 3, so it guards the fix only probabilistically.
  * R94-04: its test failed ("0 runs in 3 s").
  * R94-10: my guard failed 3 of 3, and passed 3 of 3 on the reviewed code.
* `cargo fmt --all --check`: clean. `cargo clippy -p csl-api --tests -- -D warnings`: clean.
* PostgreSQL 16 local. No S3 emulator was needed. The Windows check and pnpm were not run: no
  desktop, admin or Windows-crate code changed.

### Outstanding issues
* R97-01 (blocker), R97-02 (minor), R97-03 (minor, ADR), R97-04..R97-07 (nits).
* Still open from T2.94: R94-07 (phase 2), R94-08, R94-11 (more frequent now, R97-05) and R94-13.
* SECURITY.md "Revoked sessions" row: nothing changes while `serve` refuses `postgres`. I carry
  the Decision 2 bound into it at the phase-2 review, when `postgres` can start.

### Dependencies on other agents
* **Agent 08:**
  * R97-01 now, in `cluster/txn.rs`: close the connection when a `BusTx` is dropped with its
    transaction open, or use sqlx's transaction manager. Un-ignore both R97-01 tests.
  * R97-02 with it: count the sends in `BusTx` and re-run only after a send.
  * R97-04..R97-07 before phase 3 or optional, as marked.
  * Optional: make the R94-03 test deterministic.
* **Agent 01:** R97-03. When the listener has been down for longer than the readiness window,
  should condition 1 hold even if the `hb` send fails, given that condition 2 holds and the
  pool answers? Otherwise state that the outage `Goodbye` is best-effort in that case. Also
  R97-04 ("30–31 s after detection") and R97-07 (the verifier's no-op path also `COMMIT`s, like
  amendment item 4).
* **Lead:** gate the next `services/api` release on R97-01. Gate lifting the `serve` refusal of
  `postgres` on R97-01 and R97-02.

### Recommended next steps
1. Agent 08 fixes R97-01 and R97-02. I re-check them together with the start of phase 2.
2. Phase-2 review: §12 items 3, 5, 8 (demotion, `hl` producer), 10, task 19 (item 15 of the
   T2.96 amendment), R94-07, and the SECURITY.md revocation bound.

## 2026-12-07 — T2.102 ADR-0018 phase 2a implementation review (T2.100)

### Tasks completed
* Reviewed phase 2a against the code at `ea32a40` (diff `035ddbe..ea32a40`), not against the
  report: `cluster/leader.rs`; in `cluster/runtime.rs` the leader task, election, lease
  heartbeat and check, demotion, the executor of the fenced writes (snapshots, stats, the
  highlight transaction), the squatter and `CSLSINGL` checks, `pool_hb`, readiness (task 20,
  tightened condition 2) and the outage `Goodbye`; `cluster.rs` (`start_guard`, the guard's TCP
  options and `SHOW` read-back); `main.rs`; `tests/adr0018_phase2a.rs` and the adapted
  phase-0/1a/1b/t294/t297 tests.
* Report: `docs/reviews/review-2026-12-07-adr0018-phase2a.md`: findings R102-01..R102-11,
  positions on Agent 08's eleven ambiguities, status of R94/R97, split-brain, cancel-safety,
  "no instance ready" and flapping analysis, and the list for lifting the `serve` refusal.
* Verdict: phase 2a accepted with fixes. Fencing is correct (no two engine writers possible);
  the highlight transaction is cancel-safe. Majors R102-01 (a dying leader task never demotes;
  after a restart it never competes) and R102-02 (fenced writes starve the lease heartbeat)
  must be fixed before phase 2b's role loops merge. Phase 2b may proceed.

### Files created/modified
* Created: `docs/reviews/review-2026-12-07-adr0018-phase2a.md`.
* Created: `services/api/tests/adr0018_review_t2102.rs` with six `#[ignore]`d demonstrations
  `r102_01`..`r102_06`, each failing at its requirement assertion against `ea32a40`.
* Modified: this file. No production code was changed.

### Tests performed
* `cargo test -p csl-api --test adr0018_phase2a`, 5 runs: `ok. 23 passed; 0 failed` each.
* `cargo test -p csl-api --test adr0018_phase1a`, 3 runs: `ok. 29 passed; 0 failed` each.
* `cargo test -p csl-api --test adr0018_phase1b`, 3 runs: `ok. 23 passed; 0 failed` each.
* `cargo test -p csl-api --test adr0018_review_t2102 -- --ignored`, 3 runs: `FAILED. 0 passed;
  6 failed` each (expected: the demonstrations).
* Revert checks (local only, restored with `git checkout`): condition 2 without the lead makes
  both "every instance cut" tests fail; `pool_hb` disabled makes both task-20 half-open tests
  fail. Both are guarded.
* Full `CSL_REQUIRE_S3=1 cargo test -p csl-api` (PG 16, own moto on port 5297): every suite
  `ok`, summed 391 passed, 0 failed, 7 ignored (6 of them the new R102 demonstrations).
* `cargo fmt --all --check`: clean. `cargo clippy --workspace --all-targets -- -D warnings`:
  clean.
  The Windows check and pnpm were not run: no desktop, admin or Windows-crate code changed.

### Outstanding issues
* R102-01, R102-02 (major); R102-03, R102-05 (ADR ruling), R102-06, R102-07 (ADR timing),
  R102-08 (minor); R102-04, R102-09..R102-11 (nits).
* Still open: R94-08 (with new abort-path state, R102-01), R94-11/R97-05 (task 21), R94-13
  (optional). R94-07, R97-03 and R97-04 are closed.
* SECURITY.md "Revoked sessions" row: still deferred, `serve` still refuses `postgres`; I carry
  it to the phase-2b review together with task 19.

### Dependencies on other agents
* **Agent 08:** fix R102-01 (demote on task start/end, drop guard, a leader panic hook and
  test) and R102-02 (tick before ops in the biased select) before 2b's engine and maintenance
  loops merge; R102-03, R102-06 (lease statement proves pid and held roles), R102-07, R102-08
  before phase 3; nits optional; un-ignore each demonstration with its fix.
* **Agent 01:** rule on ambiguities 1–4 (my positions: §3 of the review): adopt `pool_hb` in the
  ADR; reword the hysteresis sentence (catch-up gate moot); accept the leader-connection
  highlight transaction; narrow "any error demotes" to exclude class 22/23 errors of the
  highlight insert after a successful `ROLLBACK`. Also R102-07's timing text if the code is not
  changed.
* **Agent 13:** platforms whose default database URL is PgBouncer (R102-08); `health_uri`
  `/health/ready` for N > 1 (still pending).
* **Agent 10:** measure the 40 s failover on a real network cut (netns/iptables) before phase 3;
  a user-space relay cannot exercise the server-side keepalive release.
* **Lead:** gate phase 2b's merge on R102-01/02; gate lifting the `serve` refusal on review §6.

### Recommended next steps
1. Agent 08 fixes R102-01 and R102-02 at the start of phase 2b.
2. Agent 01 rules on ambiguities 1–4.
3. Phase-2b review: tasks 14–16, 19, 21, review §6, and the SECURITY.md revocation row.

## 2026-12-07 — T2.105 ADR-0018 phase 2b implementation review (T2.104)

### Tasks completed
* Reviewed T2.104 (code at `3e6e406`, diff `ea32a40..3e6e406`) against ADR-0018 with the
  T2.103 rulings, the phase-2a review §6 and Agent 08's six ambiguities; every report claim was
  checked in the code. Review: `docs/reviews/review-2026-12-07-adr0018-phase2b.md`.
* Findings: R105-01 **blocker** (the release build of `csl-api` does not compile:
  `runtime.rs:2622` initialises a `cfg(debug_assertions)` field unconditionally; the Dockerfile
  builds release; CI never does); R105-02 minor (outbox ids not in commit order across a
  secret-epoch change, the feed's watermark skips the late row); R105-03 minor (a skipped
  snapshot row is not re-marked dirty); R105-04 minor (detached tenure task on a timed-out
  driver shutdown, new `AppState` cycle); R105-05 minor (serve e2e test asserts only part of
  §6 item 4); R105-06..R105-11 nits.
* Verdict: phase 2 complete once R105-01 is fixed (plus a release `cargo check` in CI);
  R105-02..R105-05 before phase 3. Split-brain, handover watermark, `single` mode, shutdown
  order and cancel safety verified (§4 of the review).

### Files created/modified
* Created `docs/reviews/review-2026-12-07-adr0018-phase2b.md`.
* Created `services/api/tests/adr0018_review_t2105.rs`: three `#[ignore]`d demonstrations
  (R105-01 release `cargo check`, R105-02 epoch-straddling batches, R105-03 skipped snapshot).
* Modified: this file. No production code was changed.

### Tests performed
* Loops (PG 16, own moto on port 5419, stopped afterwards, `CSL_REQUIRE_S3=1`):
  `adr0018_phase2b` 5/5 `ok. 19 passed`; `adr0018_phase2b_fenced` 5/5 `ok. 8 passed`;
  `adr0018_phase2b_engine` 5/5 `ok. 6 passed`; `adr0018_phase2b_serve` 5/5 `ok. 1 passed`;
  `adr0018_phase2a` 3/3 `ok. 24 passed`; `adr0018_review_t2102` 3/3 `ok. 7 passed`.
* `cargo test -p csl-api --test adr0018_review_t2105 -- --ignored`: `FAILED. 0 passed;
  3 failed` (expected: each fails at its assertion; R105-01 with E0560). Without `--ignored`:
  `ok. 0 passed; 0 failed; 3 ignored`.
* Revert checks (local only, restored with `git checkout --`): without the final fenced flush
  the engine failover test failed 5 of 5 runs (guarded; serve test does not notice); without
  the R102-06 ownership check `r102_06` failed (guarded).
* `cargo fmt --all --check`: clean. `cargo clippy --workspace --all-targets -- -D warnings`:
  clean. Windows check and pnpm not run: no Windows-crate or frontend code changed.

### Outstanding issues
* R105-01 (blocker); R105-02..R105-05 (minor); R105-06..R105-11 (nits).
* Still open: R94-08 (with R105-04), R94-13 (optional, root cause of R105-01), R102-10 (nit).
  Closed in this round: R94-07, R94-11, R97-05, R102-01..R102-09, R102-11.
* SECURITY.md "Revoked sessions" row: cross-instance revocation is now immediate in
  `postgres` mode; proposed wording in review §4.6. Not edited (outside this task's paths).

### Dependencies on other agents
* **Agent 08:** R105-01 now (add `#[cfg(debug_assertions)]` at `runtime.rs:2622`, un-ignore
  `r105_01`); R105-02 (per-server transaction lock before the seq guard in `postgres` mode),
  R105-03 (re-mark skipped snapshot rows dirty), R105-04 (abort the tenure with the loop,
  break the `EngineDriver` cycle), R105-05/06 test fixes, before phase 3; nits optional.
* **Agent 13 (CI, `.github/`) and lead:** add `cargo check --release --locked -p csl-api` to the
  `rust-linux` job (or build the API image in CI), and to the CLAUDE.md verification list.
* **Agent 01:** ADR text: "a server without a snapshot" (ambiguity 2); `notify_queue_ppm` is
  server-wide (ambiguity 4); stats age bound 60–85 s (R105-10); lease check "every fenced
  write" or add it to the tenure (R105-07); leaderless-gap events and the SEC-307 counters.
* **Agent 10:** N = 2 budget measurement and the 40 s failover on a real network cut.
* **Agent 13:** deploy docs for N = 2 (`/health/ready`, rollout, rotation note for R105-02).
* **Lead:** SECURITY.md revocation row (review §4.6).

### Recommended next steps
1. Fix R105-01 and add the release check to CI before any release or image build.
2. Agent 08 fixes R105-02..R105-05 at the start of phase 3.
3. Phase 3 per review §7: two-instance CI suite (frozen listener, leader overlap, full queue,
   flood, all listeners blocked, graceful vs. killed handover), Agent 10's measurement, RC-5
   prerequisites, alerts, deploy docs for N = 2.
