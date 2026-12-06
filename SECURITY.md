# Security & Anti-Cheat

Owner: Agent 11. Status: initial threat model (P0); audits pending (P3).

## Anti-cheat compatibility (Easy Anti-Cheat)
* Capture uses only OS-level, documented APIs (Windows.Graphics.Capture, DXGI, WASAPI
  process loopback) that operate on the compositor/audio engine, the same class of approach
  used by mainstream recorders. **No** DLL injection, API hooking, overlays rendered inside
  the game, game memory reads/writes, or input automation.
* No information is shown to the player that the game client would not show them; highlight
  data originates from the tournament server after the fact. No competitive advantage.
* We **do not** claim EAC/Facepunch approval. Formal confirmation with CSL/Facepunch is a
  tracked external dependency (PROGRESS.md §Blockers).

## Threat model (summary)
| Asset | Threat | Control |
|---|---|---|
| R2 credentials | Extraction from client | Never shipped; presigned per-part URLs ≤15 min |
| Telemetry authenticity | Forged kills to farm highlights | HMAC-SHA256 per-server secret, ±300 s skew, seq replay protection, admin-registered servers |
| Clip authenticity | Modified client uploads fake "verified" clips | Verification only via server-side event ids; client claims are untrusted |
| User sessions | Token theft | Opaque tokens hashed at rest, 15-min access, rotating refresh w/ reuse detection, Windows Credential Manager storage |
| Steam login | OpenID spoofing | Server-side `check_authentication`, strict `openid.return_to`/realm checks, claimed_id regex |
| Admin dashboard | Privilege escalation | RBAC enforced server-side on every route; audit log |
| Local IPC | Other local users talking to recorder | Named pipe ACL to current user SID, request size limits |
| Uploads | Storage abuse | Size caps, per-user quota, rate limits, content-type pinning |
| Privacy | Voice/mic recorded unintentionally | Voice/mic tracks opt-in visible toggles; never uploaded without user action or explicit auto-upload setting; local paths never sent |
| Supply chain | Malicious deps | cargo-audit, cargo-deny, pnpm audit in CI; lockfiles committed |

Findings log: `docs/reviews/security-*.md`.
