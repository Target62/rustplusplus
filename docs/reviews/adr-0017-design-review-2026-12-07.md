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
