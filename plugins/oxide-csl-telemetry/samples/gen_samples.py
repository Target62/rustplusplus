#!/usr/bin/env python3
"""Regenerates the sample batches and their signatures in this directory.

Bodies are emitted compact (no whitespace) with the same key order as CSLTelemetry.cs.
Headers files hold the *test* secret, timestamp and expected signature:
  signature = "v1=" + hex(HMAC-SHA256(secret, f"{timestamp}.{body}"))
The Rust test `contract_tests` deserializes every *.json batch into TelemetryBatch and
verifies the signature in the matching *.headers.json. The secrets here are public test
values; never use them on a real server.

Usage: python3 gen_samples.py   (writes next to this script)
"""
import hashlib
import hmac
import json
import pathlib

HERE = pathlib.Path(__file__).parent
SECRET = "sample-secret-do-not-use-in-production"
SERVER = "0198a2b4-7c3d-7e11-8a52-3f1d9c0b7a10"
T0 = 1764000000000  # ms
A1, A2, B1, B2 = "76561198000000001", "76561198000000002", "76561198000000003", "76561198000000004"


MATCH_KEY = "0198a2b4-7c3d-7e11-8a52-3f1d9c0bc0de"  # UUID, ADR-0011 / C-11


def eid(n):
    return f"0198a2b4-7c3d-7e11-8a52-3f1d9c0b{n:04x}"


def ev(n, dt, kind, match_key=MATCH_KEY, rnd=None):
    e = {"event_id": eid(n), "seq": n, "occurred_at": T0 + dt}
    e["match_key"] = match_key
    e["round"] = rnd
    e["kind"] = kind
    return e


def batch(events):
    return {
        "protocol": 1,
        "server_id": SERVER,
        "plugin_version": "csl-telemetry/1.0.0 (Oxide)",
        "events": events,
    }


samples = {}

samples["batch_match_flow"] = batch([
    ev(1, 0, {"type": "match_started", "format": "2v2", "region": "na",
              "teams": [{"team_key": "A", "name": "Team A", "players": [A1, A2]},
                        {"team_key": "B", "name": "Team B", "players": [B1, B2]}],
              "external_ref": "8v8-gg-match-48213", "tournament_name": "CSL NA Open — Zürich \U0001F3AF"},
       rnd=None),
    ev(2, 500, {"type": "player_connected", "player": A1, "display_name": "Ace"}, rnd=None),
    ev(3, 10000, {"type": "round_started", "round": 1}, rnd=1),
    ev(4, 61000, {"type": "player_downed", "attacker": A1, "victim": B1, "weapon": "rifle.ak",
                  "distance_m": 37.5, "headshot": True}, rnd=1),
    ev(5, 62000, {"type": "player_revived", "player": B1, "reviver": B2}, rnd=1),
    ev(6, 70000, {"type": "player_killed", "attacker": A2, "victim": B1, "weapon": "rifle.lr300",
                  "distance_m": 12.25, "headshot": False}, rnd=1),
    ev(7, 71000, {"type": "player_killed", "attacker": None, "victim": B2, "weapon": None,
                  "distance_m": None, "headshot": False}, rnd=1),
    ev(8, 71001, {"type": "team_eliminated", "team_key": "B"}, rnd=1),
    ev(9, 72000, {"type": "round_ended", "round": 1, "winner_team_key": "A"}, rnd=1),
    ev(10, 90000, {"type": "player_disconnected", "player": B2}, rnd=1),
    ev(11, 95000, {"type": "match_ended", "winner_team_key": "A", "reason": "completed"}, rnd=None),
])

samples["batch_single_kill"] = batch([
    ev(100, 0, {"type": "player_killed", "attacker": A1, "victim": B1, "weapon": "bow.hunting",
                "distance_m": 80.0, "headshot": True}, rnd=2),
])

samples["batch_heartbeat"] = batch([])

samples["batch_8v8_start"] = batch([
    ev(200, 0, {"type": "match_started", "format": "8v8", "region": "eu",
                "teams": [
                    {"team_key": "A", "name": "Alpha", "players": [str(76561198000001000 + i) for i in range(8)]},
                    {"team_key": "B", "name": "Bravo", "players": [str(76561198000002000 + i) for i in range(8)]}],
                "external_ref": None, "tournament_name": None}, rnd=None),
])

for name, b in samples.items():
    body = json.dumps(b, separators=(",", ":"), ensure_ascii=False)
    (HERE / f"{name}.json").write_text(body + "\n", encoding="utf-8", newline="\n")
    ts = str((T0 + 120000) // 1000)
    # Signature is over the exact body bytes, i.e. WITHOUT the trailing newline of the file.
    sig = "v1=" + hmac.new(SECRET.encode(), f"{ts}.".encode() + body.encode("utf-8"), hashlib.sha256).hexdigest()
    hdr = {"X-CSL-Server": SERVER, "X-CSL-Timestamp": ts, "X-CSL-Signature": sig,
           "secret": SECRET, "note": "Signature covers the file contents with the single trailing newline removed."}
    (HERE / f"{name}.headers.json").write_text(json.dumps(hdr, indent=2) + "\n", encoding="utf-8", newline="\n")
print("wrote", len(samples), "samples")
