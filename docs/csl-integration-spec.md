# CSL x CSL Capture integration specification

Audience: CSL's technical team (server operators and whoever runs 8v8.gg).
Status: **proposal**. Everything marked PROPOSED is something CSL Capture would like; none of it
describes an existing CSL or 8v8.gg system.

## 1. What is publicly known about CSL / 8v8.gg

Searches run during this work (web search, 2026-12-06) found **no public documentation, API,
developer portal or plugin source for CSL or 8v8.gg**. The only results were unrelated:
a Rainbow Six league also abbreviated "CSL Series" (Liquipedia), generic Rust 5v5 community
server listings, and Twitch Rivals pages. We therefore assume nothing about CSL's stack. The
project brief states that CSL operates NA/EU 1v1, 2v2, 5v5 and 8v8 Rust tournaments hosted via
8v8.gg; that is the only fact used here. Please correct anything in this document that does not
match reality.

Not verifiable from public sources (questions for CSL): how matches are run on servers today
(admin plugin? arena plugin?), whether servers are Oxide or Carbon, whether 8v8.gg accounts link
to SteamIDs, whether there is any internal API, how match ids look.

## 2. Integration model

CSL Capture never reads game memory or touches the game client or EAC. Highlight detection uses
**authoritative server-side telemetry**:

```
 Rust dedicated server (CSL-operated)             CSL Capture cloud                 Player's PC
 ┌───────────────────────────────┐   HTTPS POST   ┌──────────────────────┐  WS    ┌────────────┐
 │ Oxide/Carbon plugin           │ ─────────────► │ /v1/telemetry/batch  │ ─────► │ desktop app│
 │ CSLTelemetry.cs               │  HMAC signed   │ verify, validate,    │ Highl. │ saves clip │
 │  hooks: wound/death/recover   │  batches       │ replay-guard, engine │ Detected│ from replay│
 │  match control (cmd / API)    │                └──────────┬───────────┘        │ buffer     │
 └───────────────▲───────────────┘                           │ lookups            └────────────┘
                 │ Interface.Call API_*                      ▼ (optional, PROPOSED)
 CSL arena/tournament plugin (existing, unknown)        CSL directory API
```

Event flow for one match: `match_started` (rosters as SteamIDs, optional `external_ref` = CSL's
own match id) -> per round `round_started` -> `player_downed` / `player_killed` / `player_revived`
-> `team_eliminated` (auto) -> `round_ended` (winner) -> `match_ended`. The backend links
rosters to CSL Capture users by SteamID; the optional directory API enriches this with team and
tournament names.

Match state must come from somewhere. Options, in order of preference:
1. CSL's existing plugin calls `API_MatchStart/RoundStart/RoundEnd/MatchEnd` (see plugin README).
2. A CSL admin issues `csl.match.start ...` / `csl.round.*` on the server console or RCON.
3. A small CSL-side script drives RCON from 8v8.gg's match scheduler (CSL builds this).

Telemetry is meaningful without any CSL API: rosters come in the `match_started` event itself.

## 3. What we need from CSL

| # | Need | Why | Required? |
|---|---|---|---|
| 1 | Authorization to install the plugin on tournament servers; file access to `oxide/plugins` or `carbon/plugins` and `oxide/config`, plus RCON or console for reload | Telemetry source | **Yes** |
| 2 | Server outbound HTTPS to our backend host; NTP-synced server clocks | Delivery and signature timestamp (±300 s); event time: backwards jumps > 2 s cause late rejection | **Yes** |
| 3 | A way to start/stop match + round state on the server (section 2) and the SteamID roster for each match | Highlight context | **Yes** |
| 4 | Stable match id per match (becomes `external_ref`) and tournament name | Link clips to CSL matches | Strongly preferred |
| 5 | Directory API (section 5) or a periodic export of players/teams/tournaments | Show team/tournament names, restrict access by team | Optional (admin-entered fallback exists) |
| 6 | Account linking (OAuth2/OpenID-style) if players have CSL accounts | Show CSL identity beside Steam identity | Optional |
| 7 | Written confirmation CSL accepts the plugin and the data collected (SteamID, display name, weapon, distance) | Compliance; no official Facepunch/EAC approval is claimed | **Yes** |
| 8 | A named technical contact and a staging server | First install and rehearsal | **Yes** |

## 4. Security model

* Each game server is registered by a CSL Capture admin: `POST /v1/admin/servers` returns
  `{server_id, secret}`; the secret is shown **once**. Rotation: `POST /v1/admin/servers/{id}/rotate`
  (backend accepts old and new secret for a short grace window, see `ingest::verify_request`
  which takes a list of acceptable secrets). Disable a server by deleting/disabling its record.
* Requests carry `X-CSL-Server`, `X-CSL-Timestamp` (Unix s), `X-CSL-Signature:
  v1=hex(HMAC-SHA256(secret, "{timestamp}.{raw_body}"))`. The backend verifies over the **raw
  bytes** before parsing, rejects skew > 300 s, rejects replayed or too-old `seq` (windowed
  guard), bounds batch size (500 events, 2 MiB), field lengths and roster sizes, and requires the
  body `server_id` to equal the authenticated header. Unknown server and bad signature are
  indistinguishable (401).
* Test vectors for implementers in other languages:
  `crates/csl-telemetry/testdata/signature_vectors.json`.
* The secret lives only in the plugin config file on the server. Anyone with the file can forge
  telemetry for that server; restrict file access, rotate on staff changes. Compromise impact is
  limited to fabricated highlights for that server's matches.
* Data sent: SteamID64, display name, weapon shortname, distance, headshot flag, timestamps.
  No IPs, positions, chat, or voice.
* Directory API credential (section 5) is a bearer key issued by CSL, stored server-side only.

## 5. PROPOSED CSL directory API

Optional. CSL Capture's `HttpCslDirectory` (crate `csl-telemetry`, module `directory`) implements
this exact contract and is tested against a mock server. All endpoints are `GET` unless stated,
JSON, UTF-8, under a versioned **https** base URL chosen by CSL (plain http is refused except for loopback; responses are capped at 1 MiB; redirects are not followed; SEC-016) (e.g. `https://api.example/csl-directory/v1`).
Auth: `Authorization: Bearer <api key issued by CSL>`. `404` means "unknown" and is cached
briefly; `401/403` is a configuration error; `429/5xx` are retried with backoff (GET only).
Clients time out after 5 s. SteamIDs are **strings** (SteamID64).

| Method and path | Purpose | Success body |
|---|---|---|
| `GET /players/by-steam/{steam_id}` | CSL profile for a SteamID | `Player` |
| `GET /teams/{team_id}` | Team with roster | `Team` |
| `GET /tournaments/{tournament_id}` | Tournament | `Tournament` |
| `GET /matches/{external_ref}` | Match by the id the plugin reports (path-encoded) | `Match` |
| `POST /account-links` | Start linking a Steam-verified user to a CSL account | `LinkStart` |
| `POST /account-links/{link_id}/complete` | Finish linking with the code from the redirect | `Player` |

`Player`

| Field | Type | Notes |
|---|---|---|
| csl_player_id | string | CSL's stable id |
| steam_id | string | SteamID64 |
| display_name | string | |
| team_id | string? | |
| team_name | string? | |

`Team`: `team_id` string, `name` string, `region` ("na"|"eu"|"other")?, `roster`: array of
`{csl_player_id, steam_id, display_name, role?}`.

`Tournament`: `tournament_id`, `name`, `region`?, `format`? ("1v1"|"2v2"|"5v5"|"8v8"|"other").

`Match`: `external_ref` string, `tournament_id`?, `tournament_name`?, `format`, `region`,
`scheduled_at`? (Unix ms), `status`? ("scheduled"|"live"|"completed"|"cancelled"), `teams`: `Team[]`.

`POST /account-links` body `{steam_id, redirect_uri, state}` -> `{link_id, authorize_url,
expires_in_s}`. The user opens `authorize_url`, signs in to CSL, approves; CSL redirects the
browser to `redirect_uri?code=...&state=...`. `POST /account-links/{link_id}/complete` body
`{code, state}` -> `Player`. If CSL prefers standard OAuth2/OIDC instead, CSL Capture can adapt
(only `start/complete` change); the Steam identity is already verified by CSL Capture through
Steam OpenID, so CSL needs only to prove the CSL account to us.

Fallback without this API: an admin enters players/teams/tournaments in the CSL Capture admin
dashboard (backed by `StaticDirectory`, loadable from JSON). Account linking is then unavailable
and Steam identity is used alone.

## 6. Rollout checklist

1. CSL confirms authorization (need 7) and names a contact and staging server (8).
2. CSL Capture admin registers the staging server, hands `server_id`/secret over a secure channel.
3. Install plugin on staging; fill config; `csl.selftest`; `csl.status`.
4. Run the scripted match from the plugin README checklist; confirm events in the backend.
5. Confirm hook behaviour on the server build (`OnPlayerRecovered`, `OnPlayerRevive`).
6. Rehearsal with a real scrim; compare highlights to the match VOD; tune.
7. Production servers: register each, install, verify, document the match-control method.
8. Agree rotation procedure and who holds secrets; agree incident contact.

## 7. Infrastructure-access blockers (need humans)

* No access to CSL servers, RCON, or their plugin sources: plugin has not been run, and its C#
  has **not been compiled** in our environment (no .NET toolchain reachable; hook names are from
  uMod forum/wiki search results, not a running server).
* The uMod documentation site was not reachable from the build environment; hook signatures
  must be confirmed against the live docs/server.
* No knowledge of how CSL starts matches (need 3), whether 8v8.gg has any API, or whether
  accounts exist (needs 5 and 6).
* Production backend host/URL and admin account for `POST /v1/admin/servers` (Agent 08 / ops).
* Legal/compliance confirmation from CSL (need 7); no Facepunch/EAC approval is claimed.
