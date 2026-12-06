# CSL Telemetry (Oxide/uMod and Carbon plugin)

Server-side plugin that sends signed, batched match telemetry (downs, kills, revives, team
eliminations, round and match control) from a CSL-operated Rust dedicated server to the CSL
Capture backend (`POST /v1/telemetry/batch`). The backend turns it into highlights (ADR-0006).

It only uses documented plugin hooks on the server. It never touches a game client, EAC, or
game memory. **CSL Capture has no official approval from Facepunch/EAC; installing this plugin
on CSL's servers requires CSL's authorization.**

> Status: written against the uMod/Carbon plugin APIs but **not compiled or run in CI** (no
> .NET toolchain or Rust server in the build environment). The signing code is a pure-C#
> SHA-256/HMAC verified line-by-line against the shared vectors via a JavaScript port, and the
> `csl.selftest` command re-checks it on the real server. First install must be on a staging
> server. See "Verification checklist" below.

## Install

1. Obtain `server_id` and `secret` from a CSL Capture admin (`POST /v1/admin/servers`; the
   secret is shown once).
2. Copy `CSLTelemetry.cs` to
   * Oxide/uMod: `oxide/plugins/`
   * Carbon: `carbon/plugins/`
3. The plugin loads, writes `oxide/config/CSLTelemetry.json` (Carbon: `carbon/configs/`), and
   stays disabled with a warning until the config is valid. Fill in the config and run
   `oxide.reload CSLTelemetry` (Carbon: `c.reload CSLTelemetry`).
4. Run `csl.selftest` (expects "HMAC-SHA256 self-test passed") and `csl.status`.

Server clock requirements (NTP-synchronized, mandatory):
* The backend rejects requests whose signature timestamp is more than 300 s off.
* `occurred_at` comes from the server clock. A backwards clock jump of more than 2 s (or a
  server running behind) makes the highlight engine treat events as late and reject them, so
  keep `chrony`/`ntpd` running and avoid manual clock changes during a match.

Behaviour guaranteed for the backend (ADR-0011):
* `match_key` is a fresh UUID (UUIDv7-style) per match, so `(server_id, match_key)` never collides.
* `round_started` is emitted for every round (`csl.round start`); kills before the first
  round_started carry `round: null` and are treated as warmup. Always start the round when
  live play begins.
* Batches are flushed immediately on match start and on round start/end and match end; otherwise
  every `Batch interval` (default and maximum 2 s).
* `seq` is monotonic and persisted in blocks of 100, so it is never reused after a restart or crash.

## Config

| Key | Default | Meaning |
|---|---|---|
| Backend telemetry URL | empty | Full URL, e.g. `https://<backend>/v1/telemetry/batch`. Must be `https://` |
| Server ID | empty | UUID issued by the admin API |
| Server secret | empty | HMAC key. Stored in the config file only; never logged, never sent |
| Region | `na` | `na`, `eu`, `other` (used when a match is started with `-`) |
| Default format | `5v5` | `1v1`, `2v2`, `5v5`, `8v8`, `other` (used when started with `-`) |
| Batch interval (seconds) | 2 | Flush timer; 0.25-2 (values above 2 are clamped, highlight engine needs < 5 s) |
| Max events per batch | 100 | 1-500 |
| Max events kept in memory before spilling to disk | 2000 | Overflow goes to data-file chunks |
| Events per spill file / Max spill files | 500 / 40 | Bounded ring; when full the oldest chunk is dropped (counted in `csl.status` `dropped`) |
| HTTP timeout (seconds) | 10 | |
| Emit events when no match is active | false | Normally only match events are sent |
| Allow plain http:// backend URL | false | Development only |
| Verbose logging | false | Never prints the secret or request body |

Restrict file permissions on the config (it contains the secret). Rotate via
`POST /v1/admin/servers/{id}/rotate`, paste the new secret, reload the plugin.

## Permissions and commands

Anyone who is a server admin (`IsAdmin`), the server console / RCON, or holds
`csltelemetry.admin` (`oxide.grant user <id> csltelemetry.admin`) may use:

```
csl.match.start <format|-> <region|-> <team> <team> [<team> ...] [ext=<ref>] [tournament=<name>]
csl.round.start
csl.round.end [<winner_team_key>|-]
csl.match.end [<winner_team_key>|-] [reason=<text>]
csl.status
csl.selftest
```

`<team>` is `key[=Display Name]:steamid64,steamid64,...`, quoted if it contains spaces, e.g.

```
csl.match.start 2v2 na "A=Team Alpha:76561198000000001,76561198000000002" "B=Team Bravo:76561198000000003,76561198000000004" ext=8v8gg-match-48213 "tournament=CSL NA Open"
```

`ext=`, `tournament=` and `reason=` are reserved option prefixes. The same subcommands work in
chat as `/csl match.start ...`, `/csl round.end A`, `/csl status`.

Behaviour: one match at a time; a SteamID may be on one team only; `round.start` increments the
round counter; `match.end` closes an open round first. When every rostered member of a team has
a `player_killed` in the current round, `team_eliminated` is emitted once (disconnects do not
count as deaths; call `round.end` yourself, it is not automatic). Players not on a roster
(admins, spectators) and NPCs are ignored.

## API for other plugins (CSL's arena/tournament plugin)

Callable with `Interface.Call("API_...", args)` or a plugin reference. Control methods return
`null` on success or an error string.

```csharp
Interface.Call("API_MatchStart", "5v5", "na",
    new[] { "A=Alpha:7656...,7656...", "B=Bravo:7656...,7656..." },
    "8v8gg-match-48213", "CSL NA Open");   // format|region may be null/"-" for config defaults
Interface.Call("API_RoundStart");
Interface.Call("API_RoundEnd", "A");        // winner team key, or null
Interface.Call("API_MatchEnd", "A", "completed");
bool active = (bool)Interface.Call("API_IsMatchActive");
string key = (string)Interface.Call("API_GetMatchKey");
```

## Events and hooks

| Hook | Event |
|---|---|
| `OnPlayerWound(BasePlayer, HitInfo)` | `player_downed` |
| `OnPlayerDeath(BasePlayer, HitInfo)` | `player_killed` (+ `team_eliminated`) |
| `OnPlayerRecovered(BasePlayer)` / `OnPlayerRecover` | `player_revived` (re-checked next frame because some builds call it on death) |
| `OnPlayerRevive(BasePlayer reviver, BasePlayer player)` | attributes `reviver` (best effort; not called on all builds) |
| `OnPlayerConnected(BasePlayer)` / `OnPlayerDisconnected(BasePlayer, string)` | `player_connected` / `player_disconnected` |

Attacker = `HitInfo.InitiatorPlayer` (null for environment/NPC/suicide), weapon = held item
`shortname` (e.g. `rifle.ak`) falling back to the prefab short name, distance = Euclidean
distance attacker/victim in metres at the time of the hook, headshot = `HitInfo.isHeadshot`.
NPCs (`IsNpc` or SteamID below the SteamID64 base) are never reported. Hook names/signatures
were checked against uMod forum/wiki results, **not** against a running server; confirm in
staging (checklist).

## Wire format and delivery

JSON is hand-built to match `csl_contracts::telemetry` exactly (snake_case, `"type"` tags,
SteamIDs as strings, `"8v8"` format names). Samples with valid signatures are in `samples/`
and are deserialized and signature-checked by the Rust test suite
(`cargo test -p csl-telemetry contract_tests`).

`match_started` carries `map` (F-19, plugin 1.1.0) = the server's `server.level` convar (e.g.
`Procedural Map`, `HapisIsland`), sent only when it is 1–64 printable characters. It is
omitted when unknown: with a custom map (`server.levelurl` set) `server.level` does not name
the loaded map, so nothing is sent rather than a guess. The backend rejects a batch whose `map`
violates the contract rule. (The plugin is not compiled in CI; `ConVar.Server.level` /
`levelurl` must be confirmed in staging, checklist item 6. `samples/` predate the field and
still parse.)

Headers: `X-CSL-Server`, `X-CSL-Timestamp` (Unix seconds), `X-CSL-Signature: v1=<hex>`,
`Content-Type: application/json`. Signature = HMAC-SHA256(secret, `"{timestamp}." + body`) over
the exact UTF-8 body string.

* `seq` is monotonic and persisted in `oxide/data/CSLTelemetry/state.json` in blocks of 100
  (reserved ahead), so it is never reused after a restart or crash (gaps are fine).
* One request in flight at a time, strictly ordered. 2xx = done. Timeouts, 5xx, 408, 429, 401, 403:
  retried with exponential backoff (2 s doubling to 60 s, jittered; auth failures log once per 5
  min and retry every 60 s). 400/413/422: batch dropped and counted (a poison batch must not
  block the queue). Re-sent events are harmless: the backend de-duplicates by `seq`.
* Backlog: oldest events spill to `oxide/data/CSLTelemetry/spill_N.json` (ring of
  `Max spill files`); on unload the in-memory queue is persisted the same way. A hard crash can
  lose the last unflushed seconds of events (at most one batch interval).

## Security notes

* The secret lives only in the config file; it is never logged or placed in a URL or body.
  Anyone with it can forge telemetry for this server: protect the file, rotate on staff changes.
* Backend URL must be https (override only for dev). TLS validation is done by Oxide/Carbon.
* Commands are permission-gated; the plugin API is callable by any loaded plugin, so only load
  trusted plugins on the server.
* Only SteamIDs, display names, weapon names and distances are sent. No IPs, chat, or positions.

## Performance notes

No per-tick work: no `OnTick`/`Update` hooks, only the event hooks plus one flush timer. Per
event: one `StringBuilder` and one string. Per batch: one body string, signing over a
byte array (pure managed SHA-256, about 100 KB per batch of 100 events). Network I/O is
`webrequest.Enqueue` (async). Disk writes happen only for seq reservation (every 100 events),
spill, and unload. These are design properties, **not measured** on a loaded server.

## Verification checklist (staging, before tournament use)

1. Plugin compiles on the target Oxide and Carbon versions with no warnings that matter.
2. `csl.selftest` passes.
3. A scripted match: start, a down, a revive, a kill, a team wipe, round end, match end; confirm
   each appears in the backend with correct SteamIDs/weapon/distance and a single
   `team_eliminated`.
4. Confirm `OnPlayerRecovered`/`OnPlayerRevive` actually fire on the server build in use.
5. Block the backend, play, restore: events arrive in order, no duplicates are stored.
6. F-19: on a procedural/stock map `match_started.map` equals `server.level`; on a custom map
   (`server.levelurl`) it is absent; the admin clip view shows the same name.
   Also confirm in staging that `ConVar.Server.level` / `levelurl` compile and return what the
   convars print, and that a map name the backend rejects (empty, blank, control or bidi
   characters, over 64 characters) is never sent: `validate_batch` and the API reject the
   whole batch with a 400 for an invalid `map` (F-29), which the plugin would retry forever.
7. Restart the server mid-match: seq continues above the previous maximum.

## Backlog replay limit (QA-E2E-03)

The plugin spills telemetry to disk and replays it after a backend outage, and the backend
stores everything up to 72 h old. The highlight engine is stricter: it drops any event whose
`occurred_at` is more than 10 minutes older than the batch's receive time
(`IngestConfig::max_event_age_ms`, default 10 min, operator-configurable). A `match_started`
that is already older than that when the batch arrives is dropped, so every later event of that
match is ignored as outside a match and the match yields no highlights, although the events are
stored and acknowledged. Plugin authors should flush promptly, keep outages short, and not
expect highlights for matches replayed after more than 10 minutes. The drops are counted in
`EngineStats::ignored_stale`.
