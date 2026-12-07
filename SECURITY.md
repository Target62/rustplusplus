# Security & Anti-Cheat

Owner: Agent 11. Status: audits round 1 and round 2 done (2026-12-06); open items in
`docs/reviews/security-2026-12-round2.md`. Companion documents:
`docs/security/anti-cheat-analysis.md`, `docs/security/privacy-data-inventory.md`.

## Anti-cheat compatibility (Easy Anti-Cheat)
* Capture uses only OS-level, documented APIs (Windows.Graphics.Capture, DXGI, WASAPI
  process loopback) that operate on the compositor/audio engine, the same class of approach
  used by mainstream recorders. **No** DLL injection, API hooking, overlays rendered inside
  the game, game memory reads/writes, or input automation.
* No information is shown to the player that the game client would not show them (ADR-0012:
  no enemy alive counts, positions or kill feed until the round ends; enforced by the server and
  again by the desktop); highlight data originates from the tournament server after the fact.
  Staff sockets get the same player view (ADR-0012a, SEC-202 fixed in T2.13a): no live alive
  counts or kill feed for anyone; a delayed caster view would need a CSL decision first.
* We **do not** claim EAC/Facepunch approval. Formal confirmation with CSL/Facepunch is a
  tracked external dependency (PROGRESS.md §Blockers).

## Threat model (summary)
| Asset | Threat | Control |
|---|---|---|
| R2 credentials | Extraction from client | Never shipped; presigned per-part URLs ≤15 min |
| Telemetry authenticity | Forged kills to farm highlights | HMAC-SHA256 per-server secret, ±300 s skew, seq replay protection, admin-registered servers |
| Clip authenticity | Modified client uploads fake "verified" clips | Verification only via server-side event ids; client claims are untrusted |
| User sessions | Token theft | Opaque tokens hashed at rest, 15-min access, rotating refresh w/ reuse detection, Windows Credential Manager storage; irreversible actions (role changes, server secrets, `DELETE /v1/me` since SEC-204) need a sign-in ≤ 10 min old (`reauth_required`) |
| Realtime socket | Token in URLs/logs; socket floods | Token only in `Sec-WebSocket-Protocol` (or `Authorization`), `?access_token=` refused (SEC-013); upgrade rate limits per IP (before auth) and per user, concurrent socket caps per user and per IP (SEC-021) |
| Steam login | OpenID spoofing | Server-side `check_authentication`, strict `openid.return_to`/realm checks, claimed_id regex |
| Admin dashboard | Privilege escalation | RBAC enforced server-side on every route; audit log |
| Local IPC | Other local users talking to recorder | Named pipe ACL to current user SID, remote clients rejected, single instance, 1 MiB frame limit; peer-PID checks still to add (SEC-205) |
| Desktop WebView | XSS → local file/command abuse | Strict CSP, no FS/shell/HTTP JS APIs, commands take ids/enums not paths, asset scope = clips folder (SEC-206/210 open) |
| Uploads | Storage abuse | Size caps, per-user quota, rate limits, content-type pinning; global in-flight cap reserved in a short transaction, provider call outside any lock (M-1); thumbnails must be 128 B..512 KiB with a JPEG SOI + JFIF/Exif header, checked server-side by ranged read, and are deleted with a quarantined clip (SEC-209) |
| Upload content | Client uploads bytes other than the ones it declared (`sha256`), e.g. a polyglot behind an MP4 header | At complete: part plan, size, MP4 header sniff (F-25). After: async verifier streams the object into SHA-256; mismatch → quarantine (object deleted, hidden from staff views and downloads, audit `clip.quarantine`, owner notified) (F-27). **`sha256` is client-declared until `sha256_verification = verified`**; do not rely on it before |
| Revoked sessions | A stolen/revoked token keeps an open WebSocket | Logout, refresh reuse, role change and account deletion push `Goodbye{session_revoked}` to the session's sockets at once (in-process; other instances: periodic re-check, `CSL_WS_REVALIDATE_S`, default 60 s) (F-31). A socket also closes with `Goodbye{token_expired}` when the access token it was opened with expires (≤ 15 min; per-socket timer, F-45), so a leaked access token cannot keep a socket open past its lifetime |
| Privacy | Voice/mic recorded unintentionally | Voice/mic off by default and not mixed (ADR-0013); Voice/Mic tracks stripped on upload unless opted in (gap: voice in the Mix, SEC-201); auto-upload off by default; local paths never sent; account export/deletion |
| Supply chain | Malicious deps | cargo-audit, cargo-deny, pnpm audit in CI (non-blocking; desktop lockfile not yet covered, SEC-203); lockfiles committed |

Clip `sha256` trust (T2.9): the backend never sees clip bytes (direct-to-R2 multipart
uploads), so the `sha256` in `ClipMetadata` is **what the client declared** until the
asynchronous verifier has hashed the stored object (`services/api/src/verifier.rs`). Duplicate
detection uses declared hashes on purpose (per owner only; a disproven hash stops counting).
Provider-side multipart checksums (`x-amz-checksum-sha256`) are not relied on: R2's support was
not verifiable from official documentation in this environment, and S3-style multipart
checksums are checksums of part checksums, not the plain SHA-256 of the file.

Account deletion (`DELETE /v1/me`, SEC-009/204/207): sessions revoked, clips, uploads, objects
(clip, `approved/` copy, thumbnail) and the highlights detected for the SteamID deleted; audit
rows keep the action but lose the actor id, IP and personal detail fields (`steam_id`, `owner`,
and `editor` of `clip.assign`, replaced by `editor_deleted: true`, so the assignment history of
the clip stays intelligible without naming the person). **Kept**, because they are tournament
records produced by the game servers about every player (users and non-users alike) and are
keyed by SteamID, not by the account: raw `telemetry_events` (deleted by the telemetry retention,
default 90 d) and the `matches`/`match_teams`/`match_players`/`rounds` rosters and results (no
retention rule yet: lead/CSL decision, see privacy-data-inventory rows 7/10/21). The export
(`GET /v1/me/export`, format 2, SEC-208) lists those matches and the number of telemetry events.

Findings log: `docs/reviews/security-*.md`.
