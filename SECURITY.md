# Security & Anti-Cheat

Owner: Agent 11. Status: audits round 1 and round 2 done (2026-12-06), round 3 done 2026-12-07 at
`bd37e77`; open items below and in `docs/reviews/security-2026-12-round3.md`. Companion documents:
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
| Refresh retry window (ADR-0017, **implemented (T2.55), default off** (`CSL_REFRESH_GRACE_S=0`); design and implementation reviews `docs/reviews/adr-0017-design-review-2026-12-07.md`, T2.57 approved) | A thief on the same network replays a just-used refresh token and receives the user's pair | A used token gets back its *identical* pair only if every condition holds: <br>• within `CSL_REFRESH_GRACE_S` (0 or 30..=120 s) of its first use; <br>• its successor is unused, and the successor's access token has **never been used** (RC-2); <br>• same IPv4 address or IPv6 /64 as the first use; <br>• no replay on the previous rotation. <br>Anything else is reuse: the family is revoked as today, and `auth.refresh_reuse` names the first failing check (`outside_window`, `successor_used`, `not_armed`, `no_nonce`, `key_unavailable`, `ip_mismatch`, `consecutive_replay`, `derivation_mismatch`, `access_used`). A revoked or expired family gets 401 without revocation before any of these checks, read under the family row lock (RC-5). **Accepted residual:** a same-IP or same-/64 thief who wins the race between a lost or just-delivered response and the first use of the access token shares one access lifetime (≤ 15 min). The next refresh by either holder revokes the family, and the replay is audited (`auth.refresh_grace`, once per token). **Accepted cost of (g):** a client's abandoned attempt that the server processes after its retry's `A1` was used revokes the family, as today (bounded by the 30 s server timeout and the client rules). The first use of each access token is recorded (`first_used_at`) before the request is served, and a failed write fails the request; the realtime upgrade counts as a use. With the window off, every reuse is labelled `outside_window`. Verified in T2.57: `services/api/src/auth/refresh.rs`, `tests/t255_refresh_window.rs` |
| Refresh retry window: derivation secret (implemented (T2.55), default off) | Database (with backups, WAL and replicas) plus `CSL_SECRET_KEY` plus one old token lets an attacker derive successor tokens and silently follow a session | Successors are derived under an **ephemeral in-memory epoch key** (32 bytes from OsRng, random 63-bit epoch id, zeroized on drop, `Debug` redacted). It is rotated every G s and held at least G after its last use. It is unusable 2G after it was drawn, checked on every access, and erased from an idle process within one timer tick (at most 5 s) after that (T2.57 I-02, fixed in T2.58). It is never persisted, logged or derived from configuration (RC-1). After that, no stored data or configured key can re-derive a successor. A restart or another instance means the replay is treated as reuse (`key_unavailable`, today's behaviour). Nonce, epoch id and IP MAC are erased when the successor rotates or the family is revoked. All erasures, `prune` included, use `FOR UPDATE SKIP LOCKED` so that they cannot deadlock with a refresh. A row skipped that way is erased by the refresh holding it, in the reuse or the (d) branch; `prune` is the backstop (RC-4; T2.51 RE-1, RE-2; verified in T2.57 by tests and mutations) |
| Refresh retry window: client IP (implemented (T2.55), default off) | Wrong proxy trust makes every client resolve to the proxy or edge address, so the IP condition holds for everyone; an origin reachable around the proxy lets a caller choose its own address | The window is armed only for a global unicast client address outside `CSL_TRUSTED_PROXIES` (RC-3; `vouched_ip`: v4-mapped folded first; private, loopback, link-local, CGNAT, ULA, documentation, 6to4 and `2001::/23` incl. Teredo excluded). A replay of an unarmed rotation is reuse (`not_armed`). The IP MAC is compared in constant time. Remaining gap: legacy `CSL_TRUST_PROXY=1` behind an extra public CDN hop resolves every client to the CDN egress, which is public, so only the gate below covers it. The runbook keeps `CSL_REFRESH_GRACE_S=0` until the deployment's client-IP resolution is verified, and requires trusted ranges plus `CSL_CLIENT_IP_HEADER` behind Cloudflare or any extra edge (RC-9). The gate must also confirm that the API port is reachable only through the proxy, as in `docker-compose.prod.yml` (T2.57 I-06; runbook: Agent 13). Outcome counters per reason are logged at each prune tick, so prune must stay enabled while the window is on. They show anomalies, e.g. no `ip_mismatch` at all (RC-6) |
| Realtime socket | Token in URLs/logs; socket floods | Token only in `Sec-WebSocket-Protocol` (or `Authorization`), `?access_token=` refused (SEC-013); upgrade rate limits per IP (before auth) and per user, concurrent socket caps per user and per IP (SEC-021) |
| Steam login | OpenID spoofing | Server-side `check_authentication`, strict `openid.return_to`/realm checks, claimed_id regex |
| Admin dashboard | Privilege escalation | RBAC enforced server-side on every route; audit log |
| Local IPC | Other local users or processes talking to the recorder | Named pipe DACL `GRGW` for the current user SID only, remote clients rejected, single instance, 1 MiB frame limit; the recorder accepts only its supervisor (client PID = `--parent-pid`, same session, created before the recorder) and the desktop accepts only the recorder it spawned (`GetNamedPipeServerProcessId`, `Hello.pid`); CSPRNG session id; `ClipSaved` paths are untrusted (SEC-205, verified statically; Windows run pending) |
| Desktop WebView | XSS → local file/command abuse | Strict CSP, no FS/shell/HTTP JS APIs, commands take ids/enums not paths; asset scope = the current clips folder only (old folder forbidden, SEC-210); clips folder must be a local, non-UNC, non-device folder and the recorder confines `SaveClip` to it (`--clips-root`, SEC-206); server-supplied URLs checked (https, API origin / allowed storage hosts, no redirects, SEC-211) |
| Uploads | Storage abuse | Size caps, per-user quota, rate limits, content-type pinning; global in-flight cap reserved in a short transaction, provider call outside any lock (M-1); thumbnails must be 128 B..512 KiB with a JPEG SOI + JFIF/Exif header, checked server-side by ranged read, and are deleted with a quarantined clip (SEC-209) |
| Upload content | Client uploads bytes other than the ones it declared (`sha256`), e.g. a polyglot behind an MP4 header | At complete: part plan, size, MP4 header sniff (F-25). After: async verifier streams the object into SHA-256; mismatch → quarantine (object deleted, hidden from staff views and downloads, audit `clip.quarantine`, owner notified) (F-27). **`sha256` is client-declared until `sha256_verification = verified`**; do not rely on it before |
| Revoked sessions | A stolen/revoked token keeps an open WebSocket | Logout, refresh reuse, role change and account deletion push `Goodbye{session_revoked}` to the session's sockets at once, on every instance (in `postgres` cluster mode through the bus, ADR-0018 phase 1b; periodic re-check `CSL_WS_REVALIDATE_S`, default 60 s and at most 60 in `postgres` mode, as the backstop while the bus is degraded) (F-31). A socket also closes with `Goodbye{token_expired}` when the access token it was opened with expires (≤ 15 min; per-socket timer, F-45), so a leaked access token cannot keep a socket open past its lifetime |
| Privacy | Voice/mic recorded unintentionally | Voice/mic off by default and not mixed (ADR-0013); the Mix is self-describing (`sources`, `hdlr` names) and the upload gate decides from the file, fails closed (SEC-201 fixed); staff see `contains_private_audio`; **gap SEC-301**: the Game track's system-loopback fallback carries Discord/other apps but is labelled Game only; **gaps SEC-302/303**: the upload queue is not bound to the account and ignores a withdrawn voice opt-in; auto-upload off by default; local paths never sent; account export/deletion |
| Supply chain | Malicious deps | cargo-audit (root and desktop locks), cargo-deny (desktop without ignores), pnpm audit in a blocking CI job (SEC-203 fixed); lockfiles committed |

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
the clip stays intelligible without naming the person). Objects are queued in the same
transaction that deletes the rows; the request deletes them for at most 10 s and the maintenance
job finishes the rest (T2.15, m-8), so a slow store delays erasure of the bytes but never loses
it. **Kept**, because they are tournament
records produced by the game servers about every player (users and non-users alike) and are
keyed by SteamID, not by the account: raw `telemetry_events` (deleted by the telemetry retention,
default 90 d) and the `matches`/`match_teams`/`match_players`/`rounds` rosters and results (no
retention rule yet: lead/CSL decision, see privacy-data-inventory rows 7/10/21). The export
(`GET /v1/me/export`, format 2, SEC-208) lists those matches and the number of telemetry events.

## Open findings summary (2026-12-07, round 3 at `bd37e77`)

Detail and evidence: `docs/reviews/security-2026-12-round3.md` (round-2 items re-verified against
the code; tests listed in its §5). Windows-only controls (SEC-205 pipe peers, SEC-206 drive checks,
SEC-301) are verified statically only; the hardware checklist is in round 3 §6.

| Status | Findings | What is left |
|---|---|---|
| **Open, Medium: release blocker (pilot)** | SEC-301: Game audio falls back to system loopback (all apps, including Discord) and is labelled Game only, so it passes the SEC-201 upload gate with default settings | Agent 03 (classify errors, stamp `{game, voice}` or make the fallback opt-in), Agent 02 (handler name), Agent 07 (UI) |
| Open, Low (fix before the first public build) | SEC-302 (upload queue not bound to the account: survives sign-out and account deletion, uploads into the next account), SEC-303 (turning "Upload voice tracks" off does not stop uploads already queued with voice) | Agents 07, 06 |
| Open, Info | SEC-304 … SEC-313 (SEC-211 wiring/wildcard, client-declared voice flag, admin badge, live engine counters, shutdown gap, activation timeout, brand-copy destination, partner claim on file, old refresh family after re-login, contract private-role rule), SEC-213, 217, 218 | see round 3 §2 |
| Partly fixed | SEC-207 (roster/result retention: CSL decision, F-46), SEC-021 (caps per process, F-08d), SEC-027 (timeout path, SEC-309), SEC-005, SEC-029 | lead/CSL; Agents 08, 03 |
| Fixed in T2.13b–T2.19 (verified in round 3) | SEC-201 (designed path), 203, 204, 205, 206/011, 210, 211/017, 212, 214, 215, 216, 019; earlier: 013, 202, 208, 209, 219 | covered by `security_round2/3` (integration and csl-api), `telemetry_realtime`, `t215`/`t217_backend`, crate unit tests |

Hard rules re-checked: no game-memory access, injection, hooks or synthetic input in any product
crate (pinned by `security_round3::sec3_ok_hard_rules_*`); the recorder opens no handle to the game;
the installer and bundle texts carry "not affiliated with or endorsed by Facepunch Studios or Easy
Anti-Cheat" and no approval wording (pinned). **We do not claim EAC/Facepunch approval.**

Residual notes: the thumbnail check reads the first 11 bytes only (JPEG SOI + JFIF/Exif), so it is
a type check, not content validation (the bytes are served as `image/jpeg` only, SEC-014); the
export lists the number of telemetry events, not the events.

Findings log: `docs/reviews/security-*.md`.
