# ADR-0017 design review: refresh retry window with derived successor tokens (T2.45)

Reviewer: Agent 11 (Security & Anti-Cheat). Date: 2026-12-07. Code read at `371f22d`.
Scope: DECISIONS.md ADR-0017 (in full) and the ADR-0010 decision it amends. This is a design
review before implementation. No code exists for the window yet.

Read for this review (read-only):
* `services/api/src/auth/mod.rs`: `rotate_refresh`, `issue_tokens`, `revoke_family`,
  `revoke_user_families`, `clamp_staff_family` and `authenticate_token`.
* `services/api/src/auth/routes.rs` (`refresh`), `crypto.rs`, `auth/browser.rs` (CSRF key),
  `ratelimit.rs` (`ip_bucket`, `resolve_client_ip`, `ProxyConfig`), `state.rs` (`ClientIp`),
  `maintenance.rs` (`prune`, intervals), `app.rs` (`TimeoutLayer`) and `config.rs`.
* Migration `20261206000001_init.sql` (token tables).
* Deployment: `infra/deploy/*` (`CSL_TRUST_PROXY` in all three templates).
* Desktop `apps/desktop/src-tauri/src/auth.rs`.
* Admin `apps/admin/src/api/session.ts` and `client.ts`.
* API.md, the auth rows.

## Verdict

**Approve with required changes.** The design keeps single-use refresh tokens, reuse detection and
family revocation. It fixes a real availability problem (m-9) that clients cannot fix alone. As
written, it has one Medium design flaw and one Medium deployment dependency:

* **D17-01.** The derivation key comes from the persistent `CSL_SECRET_KEY`. An attacker with that
  key, a continuous read of the database (a replica, the WAL/PITR archive or a read-only SQL
  injection) and **any one** refresh token of a live family can follow that family's whole chain
  offline. This includes tokens used long ago. The attacker gets every new access token without
  ever presenting a refresh token, so reuse detection never fires. Today the same leak gives no
  session access at all. The ADR's erasure claim and the "already a full compromise" claim are
  both incorrect.
* **D17-02.** Condition (c) is the only anti-theft condition, and it is only as good as client-IP
  resolution. When the proxy topology is configured wrongly, every client resolves to the proxy's
  address, and (c) quietly holds for everyone.

Both are fixed by the changes below. None of them changes the wire, the decision table's shape or
the client rules. With the changes applied, a thief gains nothing in the window that they would
not have without it, except the narrow same-network race in §4. In that race the exposure is at
most one access lifetime, and an audit row is left behind.

"Supersede" is an acceptable fallback if the lead prefers no new key material at all (§6). It is
not better enough to reject the derived design in its favour.

## 1. Findings

| ID | Severity | Finding | Required change |
|---|---|---|---|
| D17-01 | **Medium** | `K_r` is derived from the persistent `CSL_SECRET_KEY`. `N` is written to the database, so it reaches WAL, replicas and backups; the `prune` erasure cannot remove it from those. Chain: the attacker knows `R_k` and reads `N_{k+1}` from `R_k`'s row, which gives `R_{k+1}` and `A_{k+1}`. Repeating this reaches the current tip. The attacker uses access tokens only, so nothing is ever presented twice. Precondition: `CSL_SECRET_KEY`, the database history and one token of the family. Impact: silent takeover of that session (staff families: admin power for up to 7 d). | RC-1 |
| D17-02 | **Medium** | (c) compares `ratelimit::ip_bucket` of `ClientIp`. Behind a proxy without correct trust settings, every request resolves to the proxy, so (c) always holds. Two cases: no `CSL_TRUST_PROXY`/`CSL_TRUSTED_PROXIES` resolves to the TCP peer, a private address; an extra CDN hop under legacy `CSL_TRUST_PROXY=1` resolves to the CDN egress, a public address. In both, a thief anywhere who replays within G gets the pair silently. Today the same thief causes an immediate revocation. No test covers the deployment's resolution. | RC-3, RC-9 (runbook) |
| D17-03 | Low | The same-network residual is larger than it needs to be, and its threat text is wrong. "Detection is deferred, not lost" fails when the thief replays, uses only `A1` and never refreshes: no reuse is ever detected (exposure ≤ one access lifetime). In the thief-first case, the user's in-window replay *joins the attacker's pair* instead of revoking it. In both cases the legitimate holder has normally **already used `A1`**. A lost response is the only case in which nobody has. | RC-2 (condition g) |
| D17-04 | Low | Concurrency and staleness. (i) After waiting on `FOR UPDATE OF t`, PostgreSQL READ COMMITTED returns the new version of `t` but the **snapshot** version of the joined `token_families` row. Reproduced here: a waiter saw `used_at`/`nonce` from the committed rotation and `f.revoked_at = NULL`, although the same transaction had revoked the family. (d) can therefore pass on stale data. (ii) The ADR reads the successor row without a lock. A replay that races a rotation of `R1` can hand out an `A1` that is still live while `R1` has just been used, which (b) is meant to prevent. | RC-5 |
| D17-05 | Low | Nonce erasure depends on `prune`. That job runs every 600 s by default, `CSL_MAINT_PRUNE_INTERVAL_S=0` disables it, and it may be down. So the "≤ about 11 min" bound has no hard limit. After RC-1 this is hygiene, but stale `N`/MAC rows should not outlive their use. | RC-4 |
| D17-06 | Info | Audit and telemetry. As written, every replay writes `auth.refresh_grace`: up to 60 rows/min per IP under `AuthIp`. The reason codes have no counter, so G cannot be tuned and a misresolved IP (D17-02) cannot be noticed. | RC-6 |
| D17-07 | Info | The derivation input `"refresh" ‖ N ‖ R0` has a variable-length label and no version or epoch byte. It is not ambiguous today, because `R0` is always 43 bytes and the labels differ in the first byte, but that holds by accident. | RC-7 |
| D17-08 | Info | Bucketing in practice: <br>• IPv4 /32 is shared under CGNAT, mobile carriers, campus and corporate NAT, VPN exits and Tor. <br>• IPv6 /64 is stable across privacy addresses (good), but some public Wi-Fi and hosting networks share one /64. <br>• Dual-stack Happy Eyeballs can switch between IPv4 and IPv6 on the retry, and a Wi-Fi/cellular handover changes the address. Both give `ip_mismatch`, so the family is revoked, which is today's behaviour. <br>Do **not** widen the buckets (/24, /48): that widens the residual for every user. Accept it and measure with RC-6. | none (text, RC-8) |
| D17-09 | Info | Clients. <br>• The server's `TimeoutLayer` (`Config::request_timeout`, 30 s, `app.rs`) answers **408**, and a rotation can commit just before it. The Agent 07 retry list (transport, timeout, 5xx, 429) omits 408. <br>• Desktop `set_tokens` today returns an error **and keeps the old `R0` in memory** when the credential store fails. That is exactly the reuse trap; the ADR's Agent 07 item already fixes it. <br>• The admin `BroadcastChannel` must not broadcast to sessions of other accounts or carry the old token (RC-10). | RC-10 |
| D17-10 | Info | Key hygiene, background. `CSL_SECRET_KEY` is used raw as the XChaCha20 key of `SecretBox`, through `SHA-256(label ‖ key)` for CSRF, and (planned) through HMAC for `K_r`. `SecretBox` has only `KEY_VERSION = 1`, so `CSL_SECRET_KEY` cannot be rotated today without breaking every game-server secret. After RC-1, ADR-0017 no longer touches this key. Recommended: HKDF-SHA256 with distinct `info` for every subkey, and the planned key versioning. | none (recommendation) |
| D17-11 | Info | The refresh response carries no `Cache-Control: no-store`, which RFC 6749 §5.1 requires for token responses. POST responses are rarely cached, but the window resends a live pair. | RC-6 (one line) |

## 2. HMAC-derived successor tokens (key source, rotation, loss, compromise)

**What the ADR gets right.**
* Derived tokens are PRF outputs under a 256-bit key: 32 bytes, 43 base64url characters.
  Without the key they cannot be told apart from today's random tokens.
* Only `SHA-256` of the tokens is stored, so ADR-0010's hashed-at-rest property holds for the
  database alone. A database read without the key reveals nothing, because `N` and the hashes
  give no path to `R1`.
* Initial pairs stay random.
* Fail closed: a key change or a missing nonce is treated as reuse, never as acceptance.

**Mint or recover with a leaked database and key (lead question).**
* **Mint new tokens: no.** Minting needs a row write. With a database *write*, an attacker can
  insert their own token hashes today anyway, so the design adds nothing there.
* **Recover: yes, as written (D17-01).** The derivation is `R_{k+1} = f(K_r, N_{k+1}, R_k)`. With
  `K_r` and the `N` history, one plaintext refresh token of a family yields every later one. The
  attacker can then use the access tokens alongside the user and never present a refresh token.
  Two of the ADR's arguments do not hold:
  * "*≤ G + prune interval*" assumes the attacker reads `N` only from the live table. WAL
    archives, PITR, streaming replicas and nightly dumps keep it. Managed Postgres keeps PITR by
    default, and the deploy README asks for backups in an R2 bucket from day one.
  * "*Holding both secrets is already a full compromise*" is overstated. Today `CSL_SECRET_KEY`
    plus a database read yields the game-server HMAC secrets (telemetry forgery) and personal
    data. It does **not** yield any user or admin session.
* Where the starting token comes from: an old copy of the user's credential store, a crash dump,
  a log line, a backup of the admin's browser profile. Today all of these are worthless once used
  ("used tokens are dead"). Under the design as written they become the start of a chain.

**Fix (RC-1): an ephemeral epoch key.**
* The derivation key is a random 32-byte key drawn from OsRng in process memory. It is replaced
  every `P = G` seconds; the current and the previous key are kept, so each key lives for
  `[start, start + 2G)`, which covers any use plus G. It is never persisted or logged, and it is
  zeroized on drop.
* The row stores the epoch number next to `N`.
* Once a key is dropped, nothing can re-derive the successor: not the database, its backups or
  `CSL_SECRET_KEY`. That makes the erasure claim true by construction.
* `used_ip_mac` under the same key becomes unlinkable after 2G (a privacy gain: an IPv4 MAC under
  a persistent key can be brute-forced over 2^32 inputs).
* **Cost.** A restart, a deploy, or a retry that reaches another instance cannot re-derive, so the
  replay is treated as reuse (reason `key_unavailable`). That is today's behaviour, limited to
  retries that straddle a restart. The deployment is single-instance by design
  (`infra/deploy/README.md`, F-08d). A future multi-instance deployment gets the window only with
  sticky routing or a shared key ring, and that decision belongs to F-08d.
* **Key rotation, loss and compromise** then need no procedure. Loss is a restart. A compromise
  requires reading process memory, which already exposes every token in flight and
  `CSL_SECRET_KEY`.

Nonce timing and races: covered by RC-4 (synchronous erasure) and RC-5 (lock order). With RC-1 a
nonce that `prune` has not yet erased is harmless after 2G.

## 3. The six window conditions

| Cond. | Necessary? | Sufficient for its purpose? | Notes |
|---|---|---|---|
| (a) ≤ G since use; G ≤ 120 and G < access TTL | Yes: bounds the residual and keeps `A1` live through the window | Yes | Also require G ≥ the clients' 30 s retry budget (startup check: 30 ≤ G ≤ 120, or 0). |
| (b) successor unused | Yes: otherwise a replay after the client moved on would return a still-live `A1` (rotation does not delete old access tokens) | Only with a lock (D17-04 ii) | RC-5: `FOR SHARE` on the successor row. |
| (c) same IP bucket | Yes: it is the only factor that ties the replay to the first caller | **No.** <br>• It depends on correct proxy configuration (D17-02). <br>• It does not stop a same-NAT or same-/64 thief (D17-08). <br>• It gives nothing against malware on the user's own machine. Such malware already holds the current token, so the window gives it nothing new either. | RC-3: arm the window only on an address that resolution can vouch for. |
| (d) family and token live, else 401 without revocation | Yes, and it matches today's order (`rotate_refresh` checks expiry before `used_at`) | Only if the family is read after the lock (D17-04 i) | RC-5. |
| (e) re-derivation checks out | Yes: integrity, fail closed | Yes, with RC-1 (key ring) and the `A1` lookup joined to a live family | RC-5, RC-7. |
| (f) no `replayed_at` on the predecessor | Yes: bounds sharing to one rotation, so a thief who keeps refreshing is caught at the next rotation | Yes. Traced cases: <br>• thief rotates `R1` first, then the user presents `R1`; <br>• the user rotates `R1`, then the thief replays it, inside or outside the window. <br>Each ends in a revocation with reason `consecutive_replay`, `outside_window` or `successor_used`. | It also blocks the window after two lost responses in a row. That is acceptable. |
| **(g) new: `A1` has never been used** | Yes. In a genuine lost response nobody has `A1`. In every theft case the first holder normally uses `A1` within milliseconds of receiving it (the desktop refreshes *because* it needs a token). | Shrinks the same-network residual from "G seconds" to "between the response and the first use of `A1`". The thief-first case becomes an immediate revocation, as today. | RC-2. Costs one nullable column and a conditional write on the first use of each access token. |

Not added, after consideration:
* **User-Agent or device binding:** the value is attacker-supplied, and a thief usually has it.
* **Proof of possession (DPoP, or a CNG/TPM-bound key on the desktop):** the real fix for token
  theft, which would make (c) unnecessary. It is a protocol change, recorded as a follow-up, not
  a condition of this ADR.

## 4. Interaction with reuse detection and family revocation

Can the window be abused to avoid detection, or to keep a stolen family alive longer than today?
These were traced with conditions (a)–(g) and RC-3/RC-5 applied:

| Scenario | Today | ADR as written | With required changes |
|---|---|---|---|
| Thief replays a used token from another network | revoke | revoke (c) | revoke (c) |
| Proxy misresolved (all clients get one bucket), thief anywhere, within G | revoke | **silent shared pair** | window not armed, so revoke (RC-3). One gap remains: legacy mode behind an extra public CDN hop, covered by the runbook (RC-9). |
| Same-bucket thief replays after the user rotated and used `A1` | revoke | shared pair; never detected if the thief does not refresh | revoke (g), reason `access_used` |
| Same-bucket thief replays in the ms between the user's response and first use | revoke | shared pair | shared pair; the next refresh by either party revokes (f); the audit row `auth.refresh_grace` remains; exposure ≤ one access lifetime if the thief never refreshes (**accepted residual**) |
| Thief uses a stolen *unused* token first, user replays within G, same bucket | revoke | **user joins the attacker's pair** | revoke (g), because the attacker used `A1` |
| Thief replays after a lost response (user never got `A1`) | revoke (and the user is signed out) | shared pair | shared pair (residual) |
| Thief with `CSL_SECRET_KEY`, database history and an old token | nothing | silent follow (D17-01) | nothing (RC-1) |
| Replay into a revoked family | 401 | 401, not revived | 401, not revived (RC-5 reads current state) |

* **Lifetime.** A replay inserts no rows, extends nothing and leaves `last_refreshed_at`, the staff
  clamp (it still runs, and it only shortens) and the 12 h idle limit unchanged. A stolen family
  cannot live longer than today.
* **Detection.** With (g), every case except the race in rows 4 and 6 revokes at once, as today.
  Those rows leave an `auth.refresh_grace` row and, if the thief refreshes, a `consecutive_replay`
  revocation.

**Accepted residual (for SECURITY.md).** A thief can share the user's pair only with all of these:
* a refresh token presented within G (60 s) of its first use;
* the same IPv4 address or IPv6 /64 as the first caller;
* an access token `A1` not yet used by anyone: in practice a lost response, or a race of a few
  milliseconds.

The thief then shares one access lifetime (≤ 15 min). The next refresh by either holder revokes
the family. The replay is audited.

## 5. Audit and telemetry

* `auth.refresh_grace`: write it **once per token**, when `replayed_at` is set, with
  `{seconds_since_use}` and the IP in the audit row's IP column, as for `auth.refresh_reuse`.
  Count later replays in a counter only. This keeps `AuthIp`-bounded floods out of the audit log.
* `auth.refresh_reuse.reason` gains:
  * `access_used`, from (g);
  * `key_unavailable`, from RC-1: the epoch key was dropped by a restart or the replay reached
    another instance;
  * `not_armed`, which replaces `no_nonce` when the first use stored no nonce (G = 0, or an
    address that RC-3 does not vouch for). `no_nonce` stays for an erased nonce.
* Counters per outcome and per reason (in-process, like `job_panics`), logged at `info` every
  maintenance tick.
  * `ip_mismatch` ≈ 0 together with many grace answers suggests misresolved IPs.
  * `key_unavailable` spikes after deploys.
  * Exposing them through `/v1/admin/stats` or the ADR-0016 monitor view (aggregate, allow-listed)
    is recommended, not required.
* Logs and audit rows never contain tokens, nonces, MACs, epoch keys or hashes (already in the
  ADR, keep the test).

## 6. Comparison with the alternatives

**"Supersede"** (mint a new pair and invalidate the first successor). With the same RC-3, (g) and
RC-5 it is secure, and arguably slightly better in one respect.

Its advantages:
* No new key material.
* No restart or instance dependency.
* No amendment of ADR-0010's "random tokens".
* In the residual race, the victim's pair is invalidated, so the victim's next call fails and
  revokes the family within seconds instead of sharing a pair.

Its costs:
* Not idempotent. If a client's abandoned attempt is processed *after* its retry (possible with
  client timeouts, the server's 30 s `TimeoutLayer` and connection resets, which is exactly the
  m-9 scenario), the later processing invalidates the pair the client kept, and the client is
  signed out.
* It needs a "superseded" state that later counts as reuse.
* It writes rows on every replay (bounded by `AuthIp`).

The derived design (with RC-1) returns the same bytes in any processing order. That is the
property the retry protocol relies on. **Supersede remains the fallback** if the lead rejects the
in-memory key ring. In that case apply RC-2, RC-3, RC-5, RC-6 and RC-9 to it unchanged, and add:
"a superseded `R1` presented later is reuse (reason `superseded`)".

**Client rules only** (short timeouts, retries, single flight, persist before use). These are
necessary and required with or without the window. They cannot repair a lost response, because
the client never received `R1`. Rejecting the window would keep today's m-9 sign-outs, which
trains users to re-login often. That is itself a phishing and fatigue risk with no security gain.

## 7. Required changes, as edits to ADR-0017

Edits are listed against the ADR's numbered decision items and checklist. The lead or Agent 01
applies them to DECISIONS.md; Agent 11 does not edit it.

**RC-1 (D17-01): ephemeral derivation key.**
* Decision 3, "Key", becomes: *"`K_e`: a 32-byte OsRng key held in process memory only, replaced
  every G seconds; the current and the previous key are kept (each lives 2G), zeroized on drop,
  never persisted, logged or derived from configuration. The row stores `successor_key_epoch`."*
* Delete the `CSL_SECRET_KEY` derivation.
* "Fail closed" adds: *"an epoch whose key is no longer held (restart, another instance) is reuse,
  reason `key_unavailable`."*
* Replace the threat bullet "Database read plus `CSL_SECRET_KEY`…" with: *"Database (including
  backups, WAL and replicas) plus `CSL_SECRET_KEY` plus any token: nothing, because the
  derivation key never leaves process memory and is gone after 2G."*
* Consequences: add *"A replay that straddles a restart, or reaches another instance, is treated
  as reuse (today's behaviour); a multi-instance deployment needs sticky routing or a shared key
  ring (F-08d)."*
* Checklist 1: add `successor_key_epoch bigint` and a CHECK that `successor_nonce`,
  `successor_key_epoch` and `used_ip_mac` are all NULL or all NOT NULL.
* Checklist 2: `crypto.rs` gains an `EpochKeyRing { current, previous }` on `AppState`, rotated by
  a timer or lazily on access, instead of `refresh_successor_key`.
* Checklist 8: replace the `derivation_mismatch (key changed…)` test with `key_unavailable` (clear
  the ring between rotation and replay). Keep a separate `derivation_mismatch` test (corrupt
  `successor_nonce`).

**RC-2 (D17-03): condition (g).**
* Decision 2 adds: *"**(g)** the access token `A1` of that pair has never been used to
  authenticate a request."*
* Decision-table row "used, (a)–(c), (e) and (f) hold" becomes "(a)–(c), (e), (f) and (g)".
* `reason` gains `access_used`.
* Checklist 1: `ALTER TABLE access_tokens ADD COLUMN first_used_at bigint;`.
* Checklist 3: in `authenticate_token`, select `first_used_at`. When it is NULL, run
  `UPDATE access_tokens SET first_used_at = $now WHERE token_hash = $1 AND first_used_at IS NULL`.
  That is one write per access token; the realtime upgrade counts as a use.
* Checklist 8: *"a replay after `A1` was used (one `GET /v1/me`) revokes with `access_used`; two
  concurrent refreshes before any use still get identical pairs."*
* Threats: rewrite the two same-bucket bullets as in §4 of this review, removing "detection is
  deferred, not lost".
* Agent 09 note: the window no longer covers a duplicated tab whose sibling has used `A1`.

**RC-3 (D17-02): arm the window only on a vouched address.**
* Decision 2 (c) adds: *"The window is armed (nonce, epoch and MAC stored) only when the resolved
  client IP parses, is global unicast, and is not inside `CSL_TRUSTED_PROXIES`. That excludes
  loopback, private, link-local, CGNAT `100.64/10`, ULA `fc00::/7`, documentation and unspecified
  addresses. Otherwise no nonce is stored, and a replay is reuse with reason `not_armed`."*
* Config: `CSL_REFRESH_GRACE_ALLOW_LOCAL_IP` (default false; tests and LAN deployments only, a
  `warn!` at startup when set).
* Checklist 8: *"a first use from 10.0.0.5 (no override) stores no nonce; the replay revokes with
  `not_armed`."*

**RC-4 (D17-05): synchronous erasure.**
* Checklist 3 adds: *"in the transaction that rotates `R1`, set `successor_nonce`,
  `successor_key_epoch` and `used_ip_mac` to NULL on its predecessor
  (`WHERE successor_id = R1.id`)."* Do the same for every token of a family in `revoke_family`,
  `revoke_user_families` and the reuse branch.
* Checklist 6 (`prune`) stays as the backstop.
* Delete "≤ about 11 min" from Threats.

**RC-5 (D17-04): locks and fresh reads.**
* Checklist 3 replaces "Read the successor row without a lock" with: *"After locking `R0`, re-read
  the family (`clamp_staff_family` also returns `revoked_at`), because the `FOR UPDATE OF t`
  re-check returns the snapshot version of the joined family row. Lock the successor row
  `FOR SHARE`. Lock order is always predecessor then successor, never the reverse, so there is no
  cycle. The `A1` lookup joins `token_families` with `revoked_at IS NULL AND expires_at > now` and
  requires `expires_at > now` on the access token."*
* Checklist 8 adds: *"rotation of `R1` concurrent with a replay of `R0` ends with either a
  replay before the rotation, or `successor_used` (never a pair whose `R1` is already used)."*

**RC-6 (D17-06, D17-11): audit, counters, headers.**
* Checklist 4 becomes: *"`auth.refresh_grace` once per token, when `replayed_at` is set, with
  `{seconds_since_use}`. Later replays are counted, not audited. `auth.refresh_reuse` with
  `{reason}`."*
* Add *"in-process counters per outcome and reason, logged every maintenance tick"*.
* Add *"`POST /v1/auth/refresh` responses (200 and 401) carry `Cache-Control: no-store`"*.

**RC-7 (D17-07): unambiguous derivation input.**
* `HMAC-SHA256(K_e, "csl/refresh-successor/v2" ‖ 0x00 ‖ label ‖ epoch_be64 ‖ N ‖ R0)`, with
  `label` one byte (`0x01` access, `0x02` refresh) and `R0` required to be exactly 43 base64url
  bytes; otherwise the window is not armed.
* Compare hashes with `subtle::ConstantTimeEq`.
* Unit tests as listed in the ADR, plus label and epoch separation.

**RC-8 (D17-08): text.**
* Threats add: *"(c) does not distinguish users behind one IPv4 address (CGNAT, NAT, VPN) or one
  /64. A dual-stack or roaming retry fails (c) and revokes, as today. Buckets are not widened."*

**RC-9 (D17-02): config and runbook gate.**
* Checklist 5 becomes: *"`CSL_REFRESH_GRACE_S` 0, or 30..=120 (at least the client retry budget),
  and below `CSL_ACCESS_TTL_S`."*
* Request to Agent 13: the runbook must say the window is meaningful only when client-IP resolution
  is right. Under Caddy or Fly, legacy `CSL_TRUST_PROXY=1` is correct. With Cloudflare or any
  extra edge, set `CSL_TRUSTED_PROXIES` to the edge ranges plus `CSL_CLIENT_IP_HEADER`, and lock
  the origin to the edge. Verify once per deployment that an audit row shows the operator's real
  public IP before turning G on in production. Until verified, ship with `CSL_REFRESH_GRACE_S=0`.

**RC-10 (D17-09): client rules.**
* Agent 07 and Agent 09: add **408** to the retry set (the server's `TimeoutLayer`).
* Agent 09, if the `BroadcastChannel` is built:
  * The message is `{ for: SHA-256(old refresh token), pair }`. Only a tab whose current refresh
    token hashes to `for` adopts it, so a tab signed in as another admin never does.
  * Never send the old token.
  * Combine it with `navigator.locks` (Web Locks, name = that hash) so duplicated tabs
    single-flight across tabs.
  * Without it, a duplicated tab behaves as today.

## 8. Follow-ups (not conditions of approval)

* Proof of possession for refresh: a DPoP-style signed request with a non-exportable key (CNG/TPM)
  on the desktop. This is the structural fix for token theft. It needs its own ADR.
* HKDF subkeys and key versioning for `CSL_SECRET_KEY` (D17-10).
* Exposing the refresh outcome counters in admin stats or the ADR-0016 monitor view.
* SECURITY.md rows for this ADR are added with status "planned" (this commit). Re-verify them
  against the implementation in the next audit round.

## T2.51 follow-up: amended ADR-0017 (2026-12-07)

Reviewer: Agent 11. Read: DECISIONS.md ADR-0017 as amended in T2.47 (`ddeb7d0`, at `47d63c2`),
against RC-1..RC-10 above and `services/api/src/auth/mod.rs`, `maintenance.rs` (`prune`) and the
token tables of `20261206000001_init.sql`. Design check only; no code exists for the window yet.

### Verdict

**Approve for implementation, with required edits RE-1 and RE-2 (both mechanical) and the text
edit RE-3.** The seven details the architect added do not weaken RC-1..RC-10. Detail (4) is
right: RC-4 applied literally (a revocation locks the family, then waits for token rows) deadlocks
with a replay that holds `R0` and waits for the family (reproduced, T8 below). The new order fixes
that for rotate, replay, reuse, logout and revoke-all. It misses one erasure: checklist 6
(`prune`) is still a plain `UPDATE`, which deadlocks with a replay, and in one ordering the
aborted transaction is the replay that should have revoked the family (RE-1). `SKIP LOCKED` never
lets a replay succeed after a revocation, but it can leave nonces armed in a revoked family until
`prune`, which relaxes RC-4 (RE-2).

### Method (scratch database)

PostgreSQL 16.15, READ COMMITTED, `deadlock_timeout` 1 s. Scratch database `csl_a11_t251`, dropped
afterwards; `csl_test` was not touched. The schema was the init token tables plus checklist 1
verbatim. Each path was a psql script in the order of Decision 6:
* replay `R0`: `R0 FOR UPDATE OF t`, then successor `FOR SHARE`, then the family re-read through
  the clamp `UPDATE … RETURNING`, then the (d) branch, the reuse branch or the 200 branch;
* rotation of `R1`;
* logout `revoke_family`;
* the `prune` erasure.

All erasures used `UPDATE … WHERE id IN (SELECT id … FOR UPDATE SKIP LOCKED)`. Interleavings
were forced with `pg_sleep`. A stress harness ran replay, rotation, logout and prune concurrently
with random 0–20 ms jitter, 150 rounds per configuration.

| # | Interleaving | Result |
|---|---|---|
| T1 | replay `R0` holds `R0` + `R1` (share), rotation of `R1` arrives | rotation waits on `R1`; replay answers 200; rotation then erases `R0` (not skipped). Replay before rotation. |
| T2 | rotation of `R1` holds `R1`, replay of `R0` arrives | rotation's predecessor erasure skips `R0` (`UPDATE 0`); replay then sees `R1` used: `successor_used`, revokes and erases `R0` and `R1` itself. No deadlock. |
| T3 | replay of `R0` holds its locks, logout runs | logout skips `R0`; the replay's clamp re-read returns `revoked_at` (fresh, not the snapshot): 401 without revocation. **`R0` stays armed** in the revoked family. |
| T4 | replay of an old `R0` (successor `R1` used and armed) against the checklist-6 plain `UPDATE` (heap scan reaches `R1` first) | **deadlock** (40P01). With prune starting 0.2 s after the replay, **the replay is the victim**: the reuse branch never runs and the family stays live (`revoked_reason` NULL, access row kept). With the `SKIP LOCKED` form: no deadlock, reuse revokes. |
| T5 | rotation holds `R1`, `prune` deletes the expired family (cascade to tokens) | deadlock (pre-existing: today's `rotate_refresh` also locks `t` before the clamp `UPDATE` of `f`). See RE-3. |
| T6 | cascade delete of a family whose chain links through `successor_id … ON DELETE SET NULL` | deletes cleanly (no self-modified-tuple error). |
| T7 | as T3 with `R1` used and armed | logout skips `R0` (`FOR UPDATE`) **and** `R1` (`FOR SHARE`): `FOR UPDATE SKIP LOCKED` also skips share-locked rows. Both stay armed. |
| T8 | as T3 with literal RC-4 (logout erasure without `SKIP LOCKED`) | deadlock; confirms detail (4) is needed. |

Stress, 150 rounds each (replay `R0`, rotate `R1`, logout, prune, concurrently):

| Prune form | Replay (d) branch | Seed | Deadlocks | Rounds leaving armed rows in the revoked family |
|---|---|---|---|---|
| `SKIP LOCKED` | rollback (as amended) | `R1` unused | 0 | 26 |
| `SKIP LOCKED` | rollback (as amended) | `R1` used + armed | 0 | 41 |
| `SKIP LOCKED` | erase family, commit (RE-2) | `R1` unused | 0 | **0** |
| `SKIP LOCKED` | erase family, commit (RE-2) | `R1` used + armed | 0 | **0** |
| plain (checklist 6 as written) | rollback | `R1` used + armed | **23** | 20 |

### Questions asked by the lead

**Deadlock freedom.** Locks taken by each path:
* rotate (unused `R0`): `R0`, family, its own new rows;
* replay (used `R0`): `R0`, then `R1` share, then family;
* reuse: as replay, then a family-wide erasure that never waits;
* logout and revoke-all: families, access tokens, then an erasure that never waits;
* `authenticate_token`'s `first_used_at` write: one access-token row, autocommit, nothing else
  held.

So the only waits are chain order (`R_k` before `R_k+1`), token before family, and family before
access token. There is no cycle among rotate, replay, reuse, logout and revoke-all. Two gaps
remain:
* **Prune.** Its plain `UPDATE` locks token rows in scan order, so it can hold a successor and
  wait for a predecessor (T4). Fixed by RE-1.
* **Cascading deletes of `token_families`.** These are prune's family delete and
  `DELETE FROM users`. They lock the family before its tokens (T5). This is pre-existing and
  limited to families expired for more than 24 h or already revoked, where every refresh answer
  is 401 anyway: a 40P01 costs a retry, never a security decision (RE-3).

**Can `SKIP LOCKED` let a replay succeed after a revocation?** No:
* Every revocation path takes the family row first.
* A replay decides (d) from the clamp `UPDATE … RETURNING` while holding the family row. That
  statement re-reads the newest committed version (T3), not the snapshot version that D17-04
  found.
* If the replay holds the family first, the revocation waits for it, and the replay is ordered
  before the revocation. Its `A1` is then deleted by the revocation.
* If the revocation commits first, the replay gets (d) and 401.
* Independently, (e) requires `A1` to be an unexpired access token of a live family, and every
  revocation deletes the family's access tokens.

**Can it leave a nonce live longer than intended?** Yes, in one case. A row skipped by a
revocation is held by a refresh. That refresh then fails (d), because the family is already
revoked, and (as amended) rolls back. Nobody erases the row until `prune`, and a later
revocation will not come, because the family is already revoked (T3, T7; 26–41 of 150 stress
rounds). Every other skip is erased by its holder:
* a rotation's skipped predecessor is held by a replay that must fail (b) and take the reuse
  branch (T2);
* a revocation that waits for the family row erases after the holder commits.

Security effect after RC-1: none. (d) is evaluated before any reuse or replay check, and the
epoch key is gone after 2G. But it contradicts RC-4 ("synchronously … on every token of a family
in `revoke_family`, `revoke_user_families`"), and with `CSL_MAINT_PRUNE_INTERVAL_S=0` the nonces
and IP MACs stay in the table indefinitely. Fixed by RE-2.

**Reason order.** Safe. Every reason in rows 1–9 leads to the same action (revoke, 401, audit),
so the order only chooses the label. The orders that matter for safety all hold:
* (d) before every reuse reason, so a dead family is neither revoked again nor revived;
* "unused" before "used";
* (b) decided under the successor's share lock.

`key_unavailable` before `ip_mismatch` is forced, because the MAC needs the key, and `no_nonce`
before `key_unavailable` is needed for the epoch. One addition: a used row with
`successor_id IS NULL` (rows used before the migration) must evaluate (b) as vacuously true and
reach `not_armed`, never "successor unused" (RE-4c).

**Details (1)–(7) against RC-1..RC-10.**

| Detail | Verdict |
|---|---|
| (1) `successor_armed` | Accepted. It only sharpens `not_armed` versus `no_nonce`. The CHECK ties a present nonce to `successor_armed = true`. No weakening. |
| (2) random 63-bit epoch id | Accepted. Better than a counter: a restart cannot make an old row look up a new key under a reused id. A collision (2^-63) looks up the wrong key, so the outcome is `derivation_mismatch` (fail closed), never acceptance. Redraw if the new id equals the previous key's (RE-4e). |
| (3) `key_unavailable` before `ip_mismatch` | Accepted, see "Reason order". |
| (4) lock order and `SKIP LOCKED` erasure | Accepted with RE-1, RE-2 and RE-3. It is needed: literal RC-4 deadlocks (T8). The successor `FOR SHARE` before the family keeps RC-5 (b) under lock (T1, T2). |
| (5) cost of (g) as a threat | Accepted and accurate. It is bounded by the server's 30 s `TimeoutLayer`, which cancels a stalled request (its transaction rolls back), and by the client rules. |
| (6) duplicated admin tabs left to F-70 | Accepted. RC-10 asked for the `BroadcastChannel` rules only "if built". Without F-70, a duplicated tab behaves as today (both sign out). That costs availability, not security. |
| (7) IP MAC `"csl/refresh-ip/v2" ‖ 0x00 ‖ bucket` | Accepted. `ip_bucket` returns a canonical string (IPv4 dotted, v4-mapped IPv6 folded to IPv4, IPv6 `…::/64`) and it is the last field, so the input is unambiguous. The label differs from `"csl/refresh-successor/v2"`, so the two uses of `K_e` are domain-separated. Optional: add `N` to the MAC input so two rows from one bucket within an epoch do not carry equal MACs. That is a small privacy gain; raw IPs are in the audit rows anyway. |

RC-1, RC-2, RC-3, RC-5 to RC-10: unchanged or strengthened. RC-4: relaxed by `SKIP LOCKED`, and
restored by RE-1 and RE-2.

### Required edits to ADR-0017 (the lead or Agent 01 applies them; Agent 11 does not edit DECISIONS.md)

**RE-1 (Low; prune erasure deadlocks and can abort a reuse revocation).**
* Decision 6, erasure bullet: add `prune` to the list of erasures that use `FOR UPDATE SKIP LOCKED`.
* Checklist 6 becomes:

  ```sql
  UPDATE refresh_tokens
     SET successor_nonce = NULL, successor_key_epoch = NULL, used_ip_mac = NULL
   WHERE id IN (SELECT id FROM refresh_tokens
                 WHERE successor_nonce IS NOT NULL AND used_at < $1   -- now - G
                 FOR UPDATE SKIP LOCKED);
  ```

* Checklist 3 adds: *"PostgreSQL's `UPDATE` has no `SKIP LOCKED` clause; every erasure uses the
  `WHERE id IN (SELECT id … FOR UPDATE SKIP LOCKED)` form."*

**RE-2 (Info; restores RC-4).**
* Decision 6, erasure bullet: replace *"that refresh then fails (b) or (d), its row is erased by
  a later revocation or `prune`"* with:

  > that refresh then fails (b) and takes the reuse branch, or fails (d); both run the family-wide
  > erasure before committing, so its rows are erased when its locks are released. `prune` is the
  > backstop.

* Checklist 3 adds: *"In the (d) branch (family revoked or expired, or token expired: 401
  without revocation), run the family-wide erasure (the same `SKIP LOCKED` statement as
  `revoke_family`) and commit instead of rolling back. Nothing else is written."* With this,
  0 of 300 stress rounds left an armed row in a revoked family, against 67 of 300 without it.
* Checklist 9, Erasure test, adds: *"a replay that holds `R0` (and `R1` share-locked) while a
  logout commits ends with 401, and afterwards no token of the family has a nonce, epoch or
  MAC."*

**RE-3 (Info; text and tests).**
* Decision 6 adds:

  > Cascading deletes of `token_families` (prune's expired-family delete, account deletion) lock
  > the family before its tokens and can deadlock with a refresh of that family. They touch only
  > families expired for more than 24 h or already revoked, where every refresh answer is 401,
  > so PostgreSQL's deadlock abort (40P01) costs one retry and no security decision. This is
  > pre-existing.

* Checklist 9, Race test: run the matrix rotate × replay × logout × revoke-all × prune, in both
  orders, repeatedly, and assert no 40P01 among them.

**RE-4 (implementation notes for checklist 3; no design change; Agent 11 checks them in the PR
review).**
* a. The (f) read of the predecessor's `replayed_at` is a plain read, with **no** lock. Locking
  it would wait for a predecessor while holding `R0`, against Decision 6. It is sound unlocked: a
  successful replay of the predecessor holds `R0 FOR SHARE` until it commits, so its
  `replayed_at` is committed before `R0` can be rotated.
* b. `authenticate_token`'s `first_used_at` write completes **before** the request is served,
  and an error fails the request closed. It is never spawned or left fire-and-forget.
  Otherwise (g)'s race widens from milliseconds to the request's duration.
* c. A used row with `successor_id IS NULL` (rows used before the migration) is reuse with
  reason `not_armed`. Add a test.
* d. `used_ip_mac` is compared with `subtle::ConstantTimeEq`, like the hashes. `vouched_ip`
  folds IPv4-mapped IPv6 to IPv4 before the address-class test, as `ip_bucket` does, so
  `::ffff:10.0.0.5` is not vouched. It treats Teredo `2001::/32` as not vouched, because Teredo
  clients of one server share a /64.
* e. The epoch ring redraws an epoch id equal to the previous key's.
* f. `clamp_staff_family` on the refresh path uses `fetch_optional`. A family deleted under the
  refresh (cascade) is `Invalid` (401), not a 500.

### SECURITY.md

The three ADR-0017 rows were updated in this commit (still "planned"): the reason codes, the
`SKIP LOCKED` erasure with holder-side erasure (RE-1, RE-2) and the cost of (g). Re-verify them
against the implementation in the next audit round.

## T2.57 implementation review (2026-12-07)

Reviewer: Agent 11. Reviewed Agent 08's T2.55 branch `worktree-agent-acd8f6cfb064fc2a5`
(`0de94dd`, `80b0864`, `01c5854`, `3e84473`, `10f940a`). It was merged `--no-ff` on top of the
integration branch at `337d94a` (merge `da46929`, no conflicts). Checked against ADR-0017 as
amended (Decisions 1–7, checklist 1–9, RE-1..RE-4) and the §7 checklist above.

Read: `services/api/src/auth/refresh.rs` (new), `auth/mod.rs`, `auth/routes.rs`, `crypto.rs`,
`ratelimit.rs`, `config.rs`, `maintenance.rs`, `state.rs`, `main.rs`, migration
`20261216100001_adr0017_refresh_retry_window.sql`, `tests/t255_refresh_window.rs`,
`services/api/README.md`, and the T2.55 section of `docs/agents/AGENT-08a-backend-integration.md`.

### Verdict

**Approve to merge.** No fix is required before merge. The implementation follows the ADR. Lock
order, every erasure, the reason order, conditions (a)–(g), the key ring, the derivation
encoding, the arming rule and the `first_used_at` write all match the ADR text. With `G = 0` (the
default) the wire behaviour is unchanged. The suite passes, and all seven mutations I tried are
caught. One test gap (I-01, Low) and five Info items are follow-ups. None of them is a security
defect in the code.

### Conformance

| Item | Where | Result |
|---|---|---|
| Lock order: `R0 FOR UPDATE OF t`, then successor `FOR SHARE`, then family | `refresh.rs:215-262` | OK. Successor locked only for a used token with a link; the family is re-read via `clamp_staff_family_opt` after both locks (D17-04 (i)). |
| (d) before every reuse reason; 401 without revocation; RE-2 erase and **commit** | `refresh.rs:266-271` | OK. See I-03 for the clamp that is committed with it. |
| Erasures in `UPDATE … WHERE id IN (SELECT … FOR UPDATE SKIP LOCKED)` form (RE-1) | `auth/mod.rs:416-447` (`erase_family_nonces`, `erase_predecessor_nonce`), `maintenance.rs` prune | OK in all five places: predecessor on rotation (`refresh.rs:416`), reuse branch (`:321`), (d) branch (`:267`), `revoke_family_in`, `revoke_user_families`, plus the prune backstop (`used_at < now − G`). Rows locked by the same transaction are not skipped (verified: the replay's own erasure clears R0 and R1). |
| Reason order 1–9 | `refresh.rs:448-523` | OK, exactly the ADR table. `NoLink` (RE-4c) falls through (b) and ends in `not_armed`; `Gone` is `successor_used` (fail closed). |
| (a) | `refresh.rs:449` | `now − used_at > G` is reuse. A backwards wall-clock step can only lengthen (a), and the monotonic key ring still bounds it (`key_unavailable`). |
| (b) under the share lock | `refresh.rs:237-254, 454-463` | OK. A concurrent rotation of R1 either commits first (`successor_used`) or waits for the replay. |
| (c) MAC compare | `refresh.rs:479-482` | `ct_eq` (`subtle`). An unparsable replay address is `ip_mismatch`. |
| (e) derivation, hashes compared in constant time, `A1` an unexpired token of a live family | `refresh.rs:494-519` | OK. Returns the stored `access_expires_at`; the body is byte-identical (tested). |
| (f) plain read of the predecessor's `replayed_at`, no lock (RE-4a) | `refresh.rs:485-492` | OK. A concurrent replay of R0 and of R1 cannot both succeed: R1's replay needs R1 used, and R0's replay needs R1 unused under the share lock. |
| (g) `first_used_at` written before serving, errors fail closed (RE-4b) | `auth/mod.rs:120-132` | OK. Awaited inline on the request path, `?` propagates (500). The realtime upgrade uses the same function, and `authenticate_token` is the only reader of `access_tokens`. |
| `replayed_at` set once; `auth.refresh_grace` once per token with `{seconds_since_use}` | `refresh.rs:290-306`, `routes.rs:690-709` | OK. Conditional `UPDATE … AND replayed_at IS NULL` under the R0 row lock. 12 concurrent replays gave one audit row (throwaway test). |
| `auth.refresh_reuse` with `{reason}`; no token material in logs or audit | `routes.rs:710-730` | OK. The log carries user, family and reason only; the test greps TRACE logs and audit rows for tokens, hashes, nonce, MAC (hex and base64url) and epoch. |
| Key ring: OsRng 32-byte key, random 63-bit epoch, redraw on equality with the previous (RE-4e), current + previous, lazy and timer rotation, both dropped after ≥ 2 periods | `crypto.rs:63-243` | OK. `Zeroizing<[u8; 32]>`, `Debug` redacted for `EpochKey`, `DerivedPair` and `EpochKeyRing`. Never persisted, logged or derived from `CSL_SECRET_KEY`. See I-02 (lifetime) and I-04 (temporaries). |
| Key kept for at least G after its last derivation | `crypto.rs:185-200` | OK. A key derives only while current (`current()` rotates first), and is demoted no earlier than that; it is dropped at the next rotation, at least one period later. Probed with random use times and P = 80 ms: never missing before G. |
| RC-7 encoding | `crypto.rs:101-131` | `HMAC(K, "csl/refresh-successor/v2" ‖ 0x00 ‖ label ‖ epoch_be64 ‖ N ‖ R0)`, R0 checked to be 43 base64url bytes; IP MAC `"csl/refresh-ip/v2" ‖ 0x00 ‖ bucket`. Matches. |
| `vouched_ip` | `ratelimit.rs:461-506` | Folds v4-mapped to IPv4 first; excludes trusted proxies (also with the override); global unicast only: v4 private, loopback, link-local, CGNAT, 0/8, 240/4, 192.0.0/24, 192.88.99/24, 198.18/15, documentation, multicast, broadcast; v6 only `2000::/3` minus `2001::/23` (Teredo and the other IETF blocks), `2001:db8::/32`, `2002::/16`, `3fff::/20`. NAT64 and v4-compatible forms fall outside `2000::/3` and are not vouched. |
| Arming only when G > 0, vouched and a 43-byte R0; otherwise no nonce, epoch or MAC and `successor_armed = false` | `refresh.rs:349-414` | OK. Counters per unarmed cause. |
| Config: default 0; 0 or 30..=120 and below `CSL_ACCESS_TTL_S`; override default false with a startup `warn!` | `config.rs`, `main.rs:170-181` | OK (unit-tested: 1, 29, 121, 900, −5, abc, G ≥ access TTL rejected). |
| Migration: columns, CHECKs, all-or-none tied to `successor_armed`, both indexes, `first_used_at` | `20261216100001_…sql` | Verbatim from checklist 1. |
| `Cache-Control: no-store` on refresh 200 and 401 | `app.rs:186` (T2.48) | OK, asserted on 200 replays and on every reuse 401. |
| RE-4f `fetch_optional` on the refresh path | `auth/mod.rs:239-263`, `refresh.rs:259` | OK (untested, see the agent's note; acceptable). |
| Dependencies | `services/api/Cargo.toml` | `hmac 0.12.1` (already in the lock file via sqlx; matches `sha2 0.10`), `zeroize 1.9.2`. No new crate in the tree. `cargo deny check`: advisories ok, bans ok, licenses ok, sources ok. |

**G = 0 versus the previous code.** Same status codes, same revocations, same sockets closed and
same rows inserted. The reuse audit row gains `{reason: "outside_window"}`; with G = 0 condition
(a) fails first, so every reuse has that label. Differences with no wire effect:
* the reuse path takes the successor's share lock;
* each rotation stores `successor_id`;
* every first use of an access token costs one conditional `UPDATE`;
* the (d) branch commits instead of rolling back (I-03);
* a family deleted under a refresh is 401 instead of 500.
`window_off_is_todays_behaviour` and the pre-existing auth suites pass unchanged.

### Findings

| ID | Severity | Finding | Fix |
|---|---|---|---|
| I-01 | Low (test adequacy) | The RC-5 (b) guarantee (no pair whose R1 is used) is protected by its own test only statistically. **Mutation M1** removes `FOR SHARE` at `refresh.rs:240`. Under it, `rotation_of_r1_versus_replay_of_r0_never_returns_a_used_successor` (40 random rounds) still passes. Only `prune_never_waits_for_rows_a_replay_holds` fails, and only because its lock-waiter probe times out. A deterministic test fails under M1 with "replay returned a pair whose R1 is used". In that test a transaction holds the family row, the rotation of R1 runs (holds R1, waits for the family), the replay of R0 is queued, and the family is released. This confirms the agent's own observation that the random matrix is a smoke test. | Agent 08, follow-up (not blocking): add that deterministic T1/T2 test to `t255_refresh_window.rs`. Assert `Rotated` plus `Reuse(SuccessorUsed)` with no armed row left, and the mirror order (the replay holds R0 + R1 share, then the rotation arrives) giving `Replayed` then `Rotated`. |
| I-02 | Info | Key lifetime. ADR Decision 3 and SECURITY.md say a key lives at most 2G. In an idle process the timer ticks every `ceil(G/2)` (`maintenance.rs:370-371`), and demotion and drop both run at the first tick after the period has elapsed (`crypto.rs:185-200`). A key can therefore stay in memory up to about 3G (2.5G after its last use). The demotion instant stored in `Ring.previous` (`crypto.rs:149, 197`) is never read. No security effect: replays are bounded by (a) and the erasures, and a process-memory read is already full compromise. | Optional: record each key's draw time, drop `previous` once `now ≥ born + 2G`, and tick every `min(G/4, 5 s)`. Or the lead changes "2G" to "about 3G" in the ADR text. |
| I-03 | Info | The (d) branch commits the staff clamp `UPDATE` of `clamp_staff_family_opt` together with the erasure. RE-2 said "nothing else is written". The clamp only shortens, is idempotent and is the SEC-005 policy. | None. Recorded. |
| I-04 | Info | `EpochKey::duplicate` (`crypto.rs:88-93`) copies the key through a stack temporary. The `Hmac<Sha256>` states (key-derived pads) are not zeroized when dropped. | None. Covered by "process memory read = full compromise" (ADR Threats). |
| I-05 | Info (ops) | The counters are logged only on the prune tick (`maintenance.rs:388`). With `CSL_MAINT_PRUNE_INTERVAL_S=0` there is no counter line and no prune backstop. The synchronous erasures still run. | Agent 13 runbook: keep prune enabled while the window is on. |
| I-06 | Info (ops) | Under legacy `CSL_TRUST_PROXY=1` the client address is the right-most `X-Forwarded-For` entry. If the origin is reachable around the proxy, a caller chooses its own bucket and (c) means nothing. `docker-compose.prod.yml` keeps the API reachable only from Caddy, and Fly routes through its edge. | Agent 13 runbook gate: in addition to the audit-IP check, confirm that the API port is not reachable except through the proxy, for Caddy and Fly too, not only for Cloudflare. |

### Tests (PostgreSQL 16, per-test databases)

* `cargo test -p csl-api --test t255_refresh_window`: `test result: ok. 29 passed; 0 failed`.
* `cargo test -p csl-api` (every target, no S3 emulator): 261 passed, 0 failed, 1 ignored.
  This includes lib `68`, `auth` `17`, `security_round1` `16`, `security_round2` `12`,
  `t246_monitoring` `15`, `t248_backend` `2` and `telemetry_realtime` `18`.
* `cargo fmt --all --check` exit 0; `cargo clippy -p csl-api --all-targets -- -D warnings` clean;
  `cargo deny check`: advisories ok, bans ok, licenses ok, sources ok.
* Throwaway adversarial tests (`tests/zz_a11_t257_throwaway.rs`, not committed), 9 passed:
  * replay after a sequential logout and after revoke-all: 401 for R0 and R1, A1 401, no new
    rows, no reuse audit;
  * replay from another bucket: revoked, and a later replay from the right bucket does not revive;
  * `::ffff:8.8.8.8` is the same bucket as `8.8.8.8` (200, same pair);
  * `::ffff:10.0.0.5` does not arm, and its replay is reuse;
  * deterministic rotation-holds-R1-then-replay, 5 rounds: always `successor_used`, nothing armed;
  * 12 concurrent replays: identical pairs, one `auth.refresh_grace` row, no new access token;
  * restart, then the row's epoch is forged to the new ring's epoch: fails closed (`ip_mismatch`);
  * concurrent first use of one unused R0 from two buckets, 8 rounds: one 200, one 401, the family
    revoked;
  * key ring with random use times and lazy rotation (P = 80 ms): the key is always held G after
    its use.
* Mutations, each applied alone, then reverted:

  | # | Mutation | Caught by |
  |---|---|---|
  | M1 | successor read without `FOR SHARE` | only incidentally by `prune_never_waits…` (lock probe); my deterministic test (I-01) |
  | M2 | (f) disabled | `reason_consecutive_replay` |
  | M3 | (d) branch rolls back without erasure (pre-RE-2) | `logout_during_a_replay…`, race matrix |
  | M6 | family erasure without `SKIP LOCKED` | `logout_during_a_replay…`, race matrix |
  | M7 | reuse branch without erasure | 10 tests |
  | M8 | `first_used_at` write spawned (fire and forget) | `a_failing_first_use_write…`, `reason_access_used` |
  | M9 | predecessor erasure without `SKIP LOCKED` | race matrix, `rotation_of_r1_versus_replay…`, my deterministic test |

  Note for re-runs: a restored file keeps an older mtime than the mutated build, so cargo reuses
  the stale binary. `touch` the file after reverting. One full run here failed for that reason
  alone, and passed after `touch`.

**Test adequacy.** Adequate for merge. Every condition, every reason, the erasure paths, T3, T4
and T7, the revocation seen after a lock wait, fail-closed `first_used_at`, the realtime upgrade
and secrecy have deterministic tests. The random matrix catches deadlocks and missing
`SKIP LOCKED` (M6, M9) but not lost locks that only change an outcome (M1, and the agent's prune
mutation). I-01 closes the one property that relies on it.

### SECURITY.md

The three ADR-0017 rows now say "implemented (T2.55), default off". Each row was re-checked
against the code above. The derivation-secret row states the ≈ 3G worst case of I-02.
