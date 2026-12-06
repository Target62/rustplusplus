// CSL Telemetry - authorized server-side tournament telemetry for CSL Capture.
//
// Single-file plugin for Oxide/uMod and Carbon (Rust). Emits signed, batched match telemetry
// (kills, downs, revives, team eliminations, round/match control) to the CSL Capture backend.
// Wire format: crates/csl-contracts/src/telemetry.rs (snake_case, "type" tags, SteamIDs as
// strings). Signing: X-CSL-Signature = "v1=" + hex(HMAC-SHA256(secret, "<ts>." + body)).
//
// This plugin only reads server-side game state through documented plugin hooks. Nothing here
// touches a game client. See README.md.

using System;
using System.Collections.Generic;
using System.Globalization;
using System.Text;
using Newtonsoft.Json;
using Oxide.Core;
using UnityEngine;

namespace Oxide.Plugins
{
    [Info("CSL Telemetry", "CSL", "1.1.0")]
    [Description("Signed tournament telemetry (kills, downs, revives, rounds, matches) for CSL Capture")]
    public class CSLTelemetry : RustPlugin
    {
        #region Constants

        private const int ProtocolVersion = 1;
        private const string PluginVersion = "csl-telemetry/1.1.0";
        private const string PermAdmin = "csltelemetry.admin";
        private const string StateFile = "CSLTelemetry/state";
        private const string SpillPrefix = "CSLTelemetry/spill_";
        private const ulong MinSteamId = 76561197960265728UL; // 0x0110000100000000
        private const int SeqReserveBlock = 100;
        private const float MaxBatchIntervalSeconds = 2f;

        // Limits mirrored from csl-telemetry::batch::BatchLimits so we never emit a batch the
        // backend would reject.
        private const int MaxKeyBytes = 128;
        private const int MaxNameBytes = 128;
        private const int MaxWeaponBytes = 64;
        private const int MaxTextBytes = 256;
        private const int MaxPlayersPerTeam = 32;
        private const int MaxTeams = 16;

        #endregion

        #region Config

        private class PluginConfig
        {
            [JsonProperty("Backend telemetry URL (https://.../v1/telemetry/batch)")]
            public string BackendUrl = "";

            [JsonProperty("Server ID (UUID issued by POST /v1/admin/servers)")]
            public string ServerId = "";

            [JsonProperty("Server secret (issued once by the admin API; never logged)")]
            public string Secret = "";

            [JsonProperty("Region (na, eu, other)")]
            public string Region = "na";

            [JsonProperty("Default format (1v1, 2v2, 5v5, 8v8, other)")]
            public string DefaultFormat = "5v5";

            [JsonProperty("Batch interval (seconds)")]
            public float BatchIntervalSeconds = 2f;

            [JsonProperty("Max events per batch (1-500)")]
            public int MaxBatchSize = 100;

            [JsonProperty("Max events kept in memory before spilling to disk")]
            public int MaxMemoryEvents = 2000;

            [JsonProperty("Events per spill file")]
            public int SpillChunkSize = 500;

            [JsonProperty("Max spill files (oldest dropped beyond this)")]
            public int MaxSpillFiles = 40;

            [JsonProperty("HTTP timeout (seconds)")]
            public float RequestTimeoutSeconds = 10f;

            [JsonProperty("Emit events when no match is active")]
            public bool EmitOutsideMatch = false;

            [JsonProperty("Allow plain http:// backend URL (development only)")]
            public bool AllowInsecureHttp = false;

            [JsonProperty("Verbose logging (never includes the secret)")]
            public bool Debug = false;
        }

        private PluginConfig _cfg;
        private bool _configOk;
        private byte[] _secretBytes;
        private string _serverIdLower;

        protected override void LoadDefaultConfig()
        {
            _cfg = new PluginConfig();
            SaveConfig();
        }

        protected override void LoadConfig()
        {
            base.LoadConfig();
            try
            {
                _cfg = Config.ReadObject<PluginConfig>();
                if (_cfg == null) throw new Exception("empty config");
                SaveConfig(); // writes back any newly added keys
            }
            catch (Exception ex)
            {
                PrintError("Config invalid, using defaults: " + ex.Message);
                LoadDefaultConfig();
            }
        }

        protected override void SaveConfig()
        {
            Config.WriteObject(_cfg, true);
        }

        private void ValidateConfig()
        {
            _configOk = false;
            if (_cfg.MaxBatchSize < 1) _cfg.MaxBatchSize = 1;
            if (_cfg.MaxBatchSize > 500) _cfg.MaxBatchSize = 500;
            if (_cfg.BatchIntervalSeconds < 0.25f) _cfg.BatchIntervalSeconds = 0.25f;
            // Highlight engine tick frontier tolerates 5 s; keep well below (ADR-0011 / AGENT-04).
            if (_cfg.BatchIntervalSeconds > MaxBatchIntervalSeconds) _cfg.BatchIntervalSeconds = MaxBatchIntervalSeconds;
            if (_cfg.SpillChunkSize < 10) _cfg.SpillChunkSize = 10;
            if (_cfg.MaxSpillFiles < 1) _cfg.MaxSpillFiles = 1;
            if (_cfg.MaxMemoryEvents < _cfg.MaxBatchSize) _cfg.MaxMemoryEvents = _cfg.MaxBatchSize;
            Guid g;
            if (string.IsNullOrEmpty(_cfg.ServerId) || !Guid.TryParse(_cfg.ServerId.Trim(), out g))
            {
                PrintWarning("Config: 'Server ID' is not a valid UUID; telemetry disabled.");
                return;
            }
            _serverIdLower = g.ToString("D").ToLowerInvariant();
            if (string.IsNullOrEmpty(_cfg.Secret))
            {
                PrintWarning("Config: 'Server secret' is empty; telemetry disabled.");
                return;
            }
            _secretBytes = Encoding.UTF8.GetBytes(_cfg.Secret);
            string url = _cfg.BackendUrl ?? "";
            bool https = url.StartsWith("https://", StringComparison.OrdinalIgnoreCase);
            bool http = url.StartsWith("http://", StringComparison.OrdinalIgnoreCase);
            if (!https && !(http && _cfg.AllowInsecureHttp))
            {
                PrintWarning("Config: 'Backend telemetry URL' must be https://; telemetry disabled.");
                return;
            }
            _configOk = true;
        }

        #endregion

        #region State (persisted)

        private class PersistedState
        {
            // Highest seq that may have been issued before the last save. After a restart new
            // events start at SeqReserved + 1, so seq is never reused even after a crash.
            public ulong SeqReserved;
            public long SpillHead;
            public long SpillTail;
            public int SpillSlots;
            public List<int> SpillCounts = new List<int>();
            public long Dropped;
        }

        private PersistedState _state;
        private ulong _nextSeq;

        private void LoadState()
        {
            try { _state = Interface.Oxide.DataFileSystem.ReadObject<PersistedState>(StateFile); }
            catch (Exception ex) { PrintError("State unreadable, starting fresh: " + ex.Message); _state = null; }
            if (_state == null) _state = new PersistedState();
            if (_state.SpillCounts == null) _state.SpillCounts = new List<int>();
            if (_state.SpillSlots <= 0) _state.SpillSlots = _cfg.MaxSpillFiles;
            _nextSeq = _state.SeqReserved + 1;
            _state.SeqReserved = _nextSeq + SeqReserveBlock - 1;
            SaveState();
        }

        private void SaveState()
        {
            Interface.Oxide.DataFileSystem.WriteObject(StateFile, _state);
        }

        private ulong NextSeq()
        {
            if (_nextSeq > _state.SeqReserved)
            {
                _state.SeqReserved = _nextSeq + SeqReserveBlock - 1;
                SaveState();
            }
            return _nextSeq++;
        }

        #endregion

        #region Match state

        private class Team
        {
            public string Key;
            public string Name;
            public List<ulong> Players = new List<ulong>();
        }

        private class MatchState
        {
            public string Key;
            public string Format;
            public string Region;
            public string ExternalRef;
            public string Tournament;
            public List<Team> Teams = new List<Team>();
            public int Round;               // 0 = no round started yet
            public bool RoundActive;
            public HashSet<ulong> DeadThisRound = new HashSet<ulong>();
            public HashSet<string> EliminatedThisRound = new HashSet<string>();

            public Team TeamOf(ulong id)
            {
                for (int i = 0; i < Teams.Count; i++)
                    if (Teams[i].Players.Contains(id)) return Teams[i];
                return null;
            }

            public Team TeamByKey(string key)
            {
                for (int i = 0; i < Teams.Count; i++)
                    if (string.Equals(Teams[i].Key, key, StringComparison.OrdinalIgnoreCase)) return Teams[i];
                return null;
            }
        }

        private MatchState _match;

        #endregion

        #region Event queue / sender

        // Queue order (oldest first): spill files [head, tail) -> _head buffer -> _memory.
        private readonly List<string> _memory = new List<string>();   // serialized event JSON
        private List<string> _head;                                    // loaded oldest spill chunk
        private bool _headLoaded;
        private bool _inFlight;
        private bool _inFlightFromHead;
        private int _inFlightCount;
        private float _nextAttemptAt;
        private float _backoff;
        private float _lastAuthWarnAt = -1000f;
        private Timer _flushTimer;
        private readonly Dictionary<ulong, ulong> _lastReviver = new Dictionary<ulong, ulong>();
        private readonly Dictionary<ulong, float> _lastRecovered = new Dictionary<ulong, float>();
        private System.Random _rng = new System.Random();

        private static readonly DateTime Epoch = new DateTime(1970, 1, 1, 0, 0, 0, DateTimeKind.Utc);

        private static long NowMs()
        {
            return (long)(DateTime.UtcNow - Epoch).TotalMilliseconds;
        }

        private string NewEventId()
        {
            // UUIDv7-style: 48-bit ms timestamp, version 7, random remainder.
            string t = NowMs().ToString("x12", CultureInfo.InvariantCulture);
            string r = Guid.NewGuid().ToString("N");
            string variant = "89ab"[_rng.Next(4)].ToString();
            return t.Substring(0, 8) + "-" + t.Substring(8, 4) + "-7" + r.Substring(0, 3) + "-" + variant + r.Substring(3, 3) + "-" + r.Substring(6, 12);
        }

        private void Emit(string kindJson, bool matchControl)
        {
            if (!_configOk) return;
            if (!matchControl && _match == null && !_cfg.EmitOutsideMatch) return;
            // Hard cap while a request pins the head of the queue.
            if (_memory.Count > _cfg.MaxMemoryEvents * 4)
            {
                _state.Dropped++;
                return;
            }
            var sb = new StringBuilder(256);
            sb.Append("{\"event_id\":\"").Append(NewEventId()).Append("\",\"seq\":").Append(NextSeq().ToString(CultureInfo.InvariantCulture));
            sb.Append(",\"occurred_at\":").Append(NowMs().ToString(CultureInfo.InvariantCulture));
            sb.Append(",\"match_key\":");
            if (_match != null) AppendString(sb, _match.Key, MaxKeyBytes); else sb.Append("null");
            sb.Append(",\"round\":");
            if (_match != null && _match.Round > 0) sb.Append(_match.Round.ToString(CultureInfo.InvariantCulture)); else sb.Append("null");
            sb.Append(",\"kind\":").Append(kindJson).Append('}');
            _memory.Add(sb.ToString());
            if (_cfg.Debug) Puts("queued event seq=" + (_nextSeq - 1) + " memory=" + _memory.Count);
        }

        private void StartFlushTimer()
        {
            if (_flushTimer != null) _flushTimer.Destroy();
            _flushTimer = timer.Every(_cfg.BatchIntervalSeconds, Flush);
        }

        private List<string> Source(out bool fromHead)
        {
            fromHead = false;
            if (_head != null && _head.Count > 0) { fromHead = true; return _head; }
            if (_headLoaded)
            {
                // head chunk fully consumed -> its slot is free
                _headLoaded = false;
                _head = null;
                if (_state.SpillCounts.Count > 0) _state.SpillCounts.RemoveAt(0);
                _state.SpillHead++;
                SaveState();
            }
            if (_state.SpillHead < _state.SpillTail)
            {
                List<string> chunk = null;
                try { chunk = Interface.Oxide.DataFileSystem.ReadObject<List<string>>(SpillName(_state.SpillHead)); }
                catch (Exception ex) { PrintError("Spill file unreadable, skipping: " + ex.Message); }
                _head = chunk ?? new List<string>();
                _headLoaded = true;
                if (_head.Count == 0) return Source(out fromHead); // empty/corrupt chunk: advance
                fromHead = true;
                return _head;
            }
            return _memory;
        }

        private string SpillName(long index)
        {
            return SpillPrefix + (index % _state.SpillSlots).ToString(CultureInfo.InvariantCulture);
        }

        private void EnforceBounds()
        {
            if (_inFlight) return; // the in-flight batch pins the head of its source list
            while (_memory.Count > _cfg.MaxMemoryEvents)
            {
                int n = Math.Min(_cfg.SpillChunkSize, _memory.Count);
                SpillMemory(n);
            }
        }

        private void SpillMemory(int n)
        {
            if (n <= 0) return;
            var chunk = _memory.GetRange(0, n);
            _memory.RemoveRange(0, n);
            long inUse = _state.SpillTail - _state.SpillHead;
            if (inUse >= _state.SpillSlots)
            {
                if (_headLoaded)
                {
                    // The oldest chunk is currently being sent and cannot be overwritten.
                    _state.Dropped += n;
                    PrintWarning("Spill ring full; dropping " + n + " newest events.");
                    return;
                }
                // Overwrite the oldest chunk (its slot is the one the new chunk needs).
                int lost = _state.SpillCounts.Count > 0 ? _state.SpillCounts[0] : 0;
                if (_state.SpillCounts.Count > 0) _state.SpillCounts.RemoveAt(0);
                _state.SpillHead++;
                _state.Dropped += lost;
                PrintWarning("Spill ring full; dropping " + lost + " oldest events.");
            }
            Interface.Oxide.DataFileSystem.WriteObject(SpillName(_state.SpillTail), chunk);
            _state.SpillTail++;
            _state.SpillCounts.Add(n);
            SaveState();
        }

        // Round/match boundaries are flushed immediately (not on the next timer tick) so the
        // backend sees them without waiting up to one interval. Flush() is a no-op while a
        // request is in flight or during backoff; the timer then picks the events up.
        private void FlushSoon()
        {
            if (_configOk) Flush();
        }

        private void Flush()
        {
            if (!_configOk || _inFlight) return;
            if (Time.realtimeSinceStartup < _nextAttemptAt) return;
            EnforceBounds();
            bool fromHead;
            List<string> src = Source(out fromHead);
            if (src.Count == 0) return;
            int n = Math.Min(src.Count, _cfg.MaxBatchSize);

            var body = new StringBuilder(n * 280 + 160);
            body.Append("{\"protocol\":").Append(ProtocolVersion.ToString(CultureInfo.InvariantCulture));
            body.Append(",\"server_id\":\"").Append(_serverIdLower).Append('"');
            body.Append(",\"plugin_version\":\"").Append(PluginVersion).Append(" (").Append(CarbonOrOxide()).Append(")\"");
            body.Append(",\"events\":[");
            for (int i = 0; i < n; i++)
            {
                if (i > 0) body.Append(',');
                body.Append(src[i]);
            }
            body.Append("]}");
            string bodyStr = body.ToString();

            string ts = (NowMs() / 1000).ToString(CultureInfo.InvariantCulture);
            string sig = Sign(_secretBytes, ts, bodyStr);
            var headers = new Dictionary<string, string>
            {
                { "Content-Type", "application/json" },
                { "X-CSL-Server", _serverIdLower },
                { "X-CSL-Timestamp", ts },
                { "X-CSL-Signature", sig }
            };

            _inFlight = true;
            _inFlightFromHead = fromHead;
            _inFlightCount = n;
            webrequest.Enqueue(_cfg.BackendUrl, bodyStr, OnBatchResponse, this, Oxide.Core.Libraries.RequestMethod.POST, headers, _cfg.RequestTimeoutSeconds);
        }

        private void OnBatchResponse(int code, string response)
        {
            _inFlight = false;
            int n = _inFlightCount;
            List<string> src = _inFlightFromHead ? _head : _memory;
            bool ok = code >= 200 && code < 300;
            // 400/413/422 mean the backend will never accept this payload: drop it rather than
            // wedge the queue behind a poison batch.
            bool poison = code == 400 || code == 413 || code == 422;
            if (ok || poison)
            {
                if (src != null) src.RemoveRange(0, Math.Min(n, src.Count));
                _backoff = 0f;
                _nextAttemptAt = 0f;
                if (poison)
                {
                    _state.Dropped += n;
                    PrintError("Backend rejected a batch of " + n + " events with HTTP " + code + "; dropped. Response: " + Truncate(response, 200));
                }
                else if (_cfg.Debug) Puts("batch of " + n + " accepted: " + Truncate(response, 100));
                EnforceBounds();
                // Drain backlog quickly instead of waiting for the next interval.
                bool fh;
                if (Source(out fh).Count > 0) timer.Once(0.05f, Flush);
                return;
            }
            _backoff = _backoff <= 0f ? 2f : Math.Min(_backoff * 2f, 60f);
            float jitter = (float)_rng.NextDouble() * _backoff * 0.25f;
            _nextAttemptAt = Time.realtimeSinceStartup + _backoff + jitter;
            if (code == 401 || code == 403)
            {
                _backoff = 60f;
                _nextAttemptAt = Time.realtimeSinceStartup + 60f;
                if (Time.realtimeSinceStartup - _lastAuthWarnAt > 300f)
                {
                    _lastAuthWarnAt = Time.realtimeSinceStartup;
                    PrintError("Backend rejected our credentials (HTTP " + code + "). Check Server ID / secret and server clock (NTP). Events are being kept.");
                }
            }
            else if (_cfg.Debug || _backoff >= 30f)
            {
                PrintWarning("Telemetry send failed (HTTP " + code + "), retry in " + (int)_backoff + "s; queued=" + QueuedCount());
            }
        }

        private int QueuedCount()
        {
            int c = _memory.Count + (_head != null ? _head.Count : 0);
            for (int i = 0; i < _state.SpillCounts.Count; i++) c += _state.SpillCounts[i];
            if (_headLoaded && _state.SpillCounts.Count > 0) c -= _state.SpillCounts[0]; // counted via _head
            return c;
        }

        private static string CarbonOrOxide()
        {
#if CARBON
            return "Carbon";
#else
            return "Oxide";
#endif
        }

        private void PersistQueueOnShutdown()
        {
            try
            {
                if (_headLoaded && _head != null)
                {
                    if (_head.Count > 0)
                    {
                        Interface.Oxide.DataFileSystem.WriteObject(SpillName(_state.SpillHead), _head);
                        if (_state.SpillCounts.Count > 0) _state.SpillCounts[0] = _head.Count;
                    }
                    else
                    {
                        if (_state.SpillCounts.Count > 0) _state.SpillCounts.RemoveAt(0);
                        _state.SpillHead++;
                    }
                    _head = null;
                    _headLoaded = false;
                }
                _inFlight = false;
                while (_memory.Count > 0) SpillMemory(Math.Min(_cfg.SpillChunkSize, _memory.Count));
                SaveState();
            }
            catch (Exception ex)
            {
                PrintError("Failed to persist queue: " + ex.Message);
            }
        }

        #endregion

        #region JSON helpers

        private static string Truncate(string s, int max)
        {
            if (s == null) return "";
            return s.Length <= max ? s : s.Substring(0, max);
        }

        /// <summary>Trim to at most maxBytes of UTF-8 without splitting a code point.</summary>
        private static string TrimBytes(string s, int maxBytes)
        {
            if (s == null) return "";
            if (Encoding.UTF8.GetByteCount(s) <= maxBytes) return s;
            int len = Math.Min(s.Length, maxBytes);
            while (len > 0)
            {
                string cut = s.Substring(0, len);
                if (Encoding.UTF8.GetByteCount(cut) <= maxBytes && !char.IsHighSurrogate(cut[cut.Length - 1])) return cut;
                len--;
            }
            return "";
        }

        private static void AppendString(StringBuilder sb, string s, int maxBytes)
        {
            s = TrimBytes(s, maxBytes);
            sb.Append('"');
            for (int i = 0; i < s.Length; i++)
            {
                char c = s[i];
                switch (c)
                {
                    case '"': sb.Append("\\\""); break;
                    case '\\': sb.Append("\\\\"); break;
                    case '\n': sb.Append("\\n"); break;
                    case '\r': sb.Append("\\r"); break;
                    case '\t': sb.Append("\\t"); break;
                    default:
                        if (c < 0x20) sb.Append("\\u").Append(((int)c).ToString("x4", CultureInfo.InvariantCulture));
                        else sb.Append(c);
                        break;
                }
            }
            sb.Append('"');
        }

        /// F-19: the server's level name (`server.level`, e.g. "Procedural Map", "HapisIsland"),
        /// or null when it is unknown. With a custom map (`server.levelurl` set) `server.level`
        /// does not name the loaded map, so null is sent rather than a guess.
        private static string CurrentMapName()
        {
            try
            {
                if (!string.IsNullOrEmpty(ConVar.Server.levelurl)) return null;
                return SanitizeMapName(ConVar.Server.level);
            }
            catch (Exception)
            {
                return null;
            }
        }

        /// Contract rule (csl_contracts::telemetry::is_valid_map_name): 1..=64 characters, not
        /// blank, no control, zero-width or bidi-override characters. Anything else -> null (the
        /// backend would reject the whole batch otherwise). Never truncated: a shortened name
        /// would be a different name.
        internal static string SanitizeMapName(string s)
        {
            if (s == null) return null;
            s = s.Trim();
            if (s.Length == 0) return null;
            int scalars = 0;
            for (int i = 0; i < s.Length; i++)
            {
                char c = s[i];
                if (char.IsHighSurrogate(c) && i + 1 < s.Length && char.IsLowSurrogate(s[i + 1])) i++;
                else if (char.IsSurrogate(c)) return null;
                else if (char.IsControl(c)) return null;
                else if ((c >= '​' && c <= '‏') || (c >= '‪' && c <= '‮')
                         || (c >= '⁠' && c <= '⁩') || c == '﻿') return null;
                scalars++;
            }
            return scalars <= 64 ? s : null;
        }

        private static void AppendOptString(StringBuilder sb, string s, int maxBytes)
        {
            if (string.IsNullOrEmpty(s)) sb.Append("null"); else AppendString(sb, s, maxBytes);
        }

        private static void AppendSteam(StringBuilder sb, ulong id)
        {
            sb.Append('"').Append(id.ToString(CultureInfo.InvariantCulture)).Append('"');
        }

        private static void AppendOptSteam(StringBuilder sb, ulong id)
        {
            if (id == 0UL) sb.Append("null"); else AppendSteam(sb, id);
        }

        private static string Fmt(float v)
        {
            return v.ToString("0.##", CultureInfo.InvariantCulture);
        }

        #endregion

        #region SHA-256 / HMAC-SHA256 (pure C#, no System.Security dependency)

        // Pure implementation so the plugin compiles under Oxide's compiler whitelist without
        // relying on System.Security.Cryptography being permitted. Verified against the shared
        // cross-language vectors (crates/csl-telemetry/testdata/signature_vectors.json) by the
        // `csl.selftest` console command.

        private static readonly uint[] K256 =
        {
            0x428a2f98u, 0x71374491u, 0xb5c0fbcfu, 0xe9b5dba5u, 0x3956c25bu, 0x59f111f1u, 0x923f82a4u, 0xab1c5ed5u,
            0xd807aa98u, 0x12835b01u, 0x243185beu, 0x550c7dc3u, 0x72be5d74u, 0x80deb1feu, 0x9bdc06a7u, 0xc19bf174u,
            0xe49b69c1u, 0xefbe4786u, 0x0fc19dc6u, 0x240ca1ccu, 0x2de92c6fu, 0x4a7484aau, 0x5cb0a9dcu, 0x76f988dau,
            0x983e5152u, 0xa831c66du, 0xb00327c8u, 0xbf597fc7u, 0xc6e00bf3u, 0xd5a79147u, 0x06ca6351u, 0x14292967u,
            0x27b70a85u, 0x2e1b2138u, 0x4d2c6dfcu, 0x53380d13u, 0x650a7354u, 0x766a0abbu, 0x81c2c92eu, 0x92722c85u,
            0xa2bfe8a1u, 0xa81a664bu, 0xc24b8b70u, 0xc76c51a3u, 0xd192e819u, 0xd6990624u, 0xf40e3585u, 0x106aa070u,
            0x19a4c116u, 0x1e376c08u, 0x2748774cu, 0x34b0bcb5u, 0x391c0cb3u, 0x4ed8aa4au, 0x5b9cca4fu, 0x682e6ff3u,
            0x748f82eeu, 0x78a5636fu, 0x84c87814u, 0x8cc70208u, 0x90befffau, 0xa4506cebu, 0xbef9a3f7u, 0xc67178f2u
        };

        private static uint Ror(uint x, int n)
        {
            return (x >> n) | (x << (32 - n));
        }

        private static byte[] Sha256(byte[] data)
        {
            unchecked
            {
                uint[] h =
                {
                    0x6a09e667u, 0xbb67ae85u, 0x3c6ef372u, 0xa54ff53au,
                    0x510e527fu, 0x9b05688cu, 0x1f83d9abu, 0x5be0cd19u
                };
                long bitLen = (long)data.Length * 8L;
                int padLen = ((data.Length + 9 + 63) / 64) * 64;
                byte[] msg = new byte[padLen];
                Buffer.BlockCopy(data, 0, msg, 0, data.Length);
                msg[data.Length] = 0x80;
                for (int i = 0; i < 8; i++) msg[padLen - 1 - i] = (byte)((ulong)bitLen >> (8 * i));

                uint[] w = new uint[64];
                for (int off = 0; off < padLen; off += 64)
                {
                    for (int t = 0; t < 16; t++)
                    {
                        int j = off + t * 4;
                        w[t] = ((uint)msg[j] << 24) | ((uint)msg[j + 1] << 16) | ((uint)msg[j + 2] << 8) | (uint)msg[j + 3];
                    }
                    for (int t = 16; t < 64; t++)
                    {
                        uint s0 = Ror(w[t - 15], 7) ^ Ror(w[t - 15], 18) ^ (w[t - 15] >> 3);
                        uint s1 = Ror(w[t - 2], 17) ^ Ror(w[t - 2], 19) ^ (w[t - 2] >> 10);
                        w[t] = w[t - 16] + s0 + w[t - 7] + s1;
                    }
                    uint a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5], g = h[6], hh = h[7];
                    for (int t = 0; t < 64; t++)
                    {
                        uint S1 = Ror(e, 6) ^ Ror(e, 11) ^ Ror(e, 25);
                        uint ch = (e & f) ^ (~e & g);
                        uint t1 = hh + S1 + ch + K256[t] + w[t];
                        uint S0 = Ror(a, 2) ^ Ror(a, 13) ^ Ror(a, 22);
                        uint maj = (a & b) ^ (a & c) ^ (b & c);
                        uint t2 = S0 + maj;
                        hh = g; g = f; f = e; e = d + t1; d = c; c = b; b = a; a = t1 + t2;
                    }
                    h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e; h[5] += f; h[6] += g; h[7] += hh;
                }
                byte[] outp = new byte[32];
                for (int i = 0; i < 8; i++)
                {
                    outp[i * 4] = (byte)(h[i] >> 24);
                    outp[i * 4 + 1] = (byte)(h[i] >> 16);
                    outp[i * 4 + 2] = (byte)(h[i] >> 8);
                    outp[i * 4 + 3] = (byte)h[i];
                }
                return outp;
            }
        }

        private static byte[] HmacSha256(byte[] key, byte[] message)
        {
            if (key.Length > 64) key = Sha256(key);
            byte[] ipad = new byte[64 + message.Length];
            byte[] opad = new byte[64 + 32];
            for (int i = 0; i < 64; i++)
            {
                byte kb = i < key.Length ? key[i] : (byte)0;
                ipad[i] = (byte)(kb ^ 0x36);
                opad[i] = (byte)(kb ^ 0x5c);
            }
            Buffer.BlockCopy(message, 0, ipad, 64, message.Length);
            byte[] inner = Sha256(ipad);
            Buffer.BlockCopy(inner, 0, opad, 64, 32);
            return Sha256(opad);
        }

        private static string Sign(byte[] secret, string timestamp, string body)
        {
            byte[] msg = Encoding.UTF8.GetBytes(timestamp + "." + body);
            byte[] mac = HmacSha256(secret, msg);
            var sb = new StringBuilder(3 + 64);
            sb.Append("v1=");
            for (int i = 0; i < mac.Length; i++) sb.Append(mac[i].ToString("x2", CultureInfo.InvariantCulture));
            return sb.ToString();
        }

        private bool SelfTest()
        {
            bool ok = true;
            ok &= SelfCase("test-secret", "1700000000", "{\"a\":1}", "v1=8cb2c3355fca388e9ac2caec004f4d5d7045d74937ab5faad61dc11682247a9f");
            ok &= SelfCase("test-secret", "1700000123", "", "v1=2681869607d95fcdccb31ac5bf28473b6aa069442d07c65804ac616e120d9901");
            ok &= SelfCase("sécret-κλειδί-\U0001F511", "1735689600",
                "{\"protocol\":1,\"display_name\":\"Zoë — 日本語 \U0001F3AF\",\"note\":\"café\"}",
                "v1=dd0043ee379275b5efdc9a49c21d27e079903ffcd119595e81b4d35bbec4257a");
            return ok;
        }

        private bool SelfCase(string secret, string ts, string body, string expected)
        {
            string got = Sign(Encoding.UTF8.GetBytes(secret), ts, body);
            if (got != expected) { PrintError("selftest FAILED for ts=" + ts + " got " + got); return false; }
            return true;
        }

        #endregion

        #region Oxide lifecycle

        private void Init()
        {
            permission.RegisterPermission(PermAdmin, this);
            ValidateConfig();
            LoadState();
        }

        private void OnServerInitialized()
        {
            if (!SelfTest()) { PrintError("HMAC self-test failed; telemetry disabled."); _configOk = false; }
            if (_configOk) StartFlushTimer();
            Puts(_configOk ? "Telemetry enabled for server " + _serverIdLower : "Telemetry DISABLED (see warnings above).");
        }

        private void Unload()
        {
            if (_flushTimer != null) _flushTimer.Destroy();
            if (_match != null && _configOk)
            {
                // Server/plugin going away mid-match: close it so the backend does not keep it open.
                Emit(BuildMatchEnded(null, "plugin_unloaded"), true);
                _match = null;
            }
            if (_state != null) PersistQueueOnShutdown();
        }

        #endregion

        #region Game hooks

        private static bool IsRealPlayer(BasePlayer p)
        {
            return p != null && !p.IsNpc && p.userID >= MinSteamId;
        }

        private static string WeaponName(HitInfo info)
        {
            if (info == null) return null;
            try
            {
                var w = info.Weapon;
                if (w != null)
                {
                    var item = w.GetItem();
                    if (item != null && item.info != null) return item.info.shortname;
                }
                if (info.WeaponPrefab != null) return info.WeaponPrefab.ShortPrefabName;
            }
            catch (Exception) { }
            return null;
        }

        private static float DistanceM(BasePlayer attacker, BasePlayer victim)
        {
            if (attacker == null || victim == null) return -1f;
            float d = Vector3.Distance(attacker.transform.position, victim.transform.position);
            if (float.IsNaN(d) || float.IsInfinity(d)) return -1f;
            return Mathf.Clamp(d, 0f, 10000f);
        }

        private bool Relevant(ulong victim)
        {
            if (_match == null) return _cfg.EmitOutsideMatch;
            return _match.TeamOf(victim) != null; // ignore admins/spectators/non-roster players
        }

        private string BuildCombat(string type, BasePlayer victim, HitInfo info)
        {
            BasePlayer attacker = info != null ? info.InitiatorPlayer : null;
            bool realAttacker = IsRealPlayer(attacker) && attacker != victim;
            var sb = new StringBuilder(160);
            sb.Append("{\"type\":\"").Append(type).Append("\",\"attacker\":");
            if (realAttacker) AppendSteam(sb, attacker.userID); else sb.Append("null");
            sb.Append(",\"victim\":");
            AppendSteam(sb, victim.userID);
            sb.Append(",\"weapon\":");
            AppendOptString(sb, realAttacker ? WeaponName(info) : null, MaxWeaponBytes);
            float d = realAttacker ? DistanceM(attacker, victim) : -1f;
            sb.Append(",\"distance_m\":");
            if (d >= 0f) sb.Append(Fmt(d)); else sb.Append("null");
            bool hs = false;
            try { hs = info != null && info.isHeadshot; } catch (Exception) { }
            sb.Append(",\"headshot\":").Append(hs ? "true" : "false").Append('}');
            return sb.ToString();
        }

        // Oxide: object OnPlayerWound(BasePlayer, HitInfo). Returning null lets the game proceed.
        private object OnPlayerWound(BasePlayer player, HitInfo info)
        {
            try
            {
                if (!_configOk || !IsRealPlayer(player) || !Relevant(player.userID)) return null;
                Emit(BuildCombat("player_downed", player, info), false);
            }
            catch (Exception ex) { PrintError("OnPlayerWound: " + ex.Message); }
            return null;
        }

        // Oxide: object OnPlayerDeath(BasePlayer, HitInfo). `info` may be null.
        private object OnPlayerDeath(BasePlayer player, HitInfo info)
        {
            try
            {
                if (!_configOk || !IsRealPlayer(player) || !Relevant(player.userID)) return null;
                Emit(BuildCombat("player_killed", player, info), false);
                _lastReviver.Remove(player.userID);
                CheckElimination(player.userID);
            }
            catch (Exception ex) { PrintError("OnPlayerDeath: " + ex.Message); }
            return null;
        }

        // OnPlayerRevive(reviver, target) is best-effort (some Rust versions do not call it);
        // used only to attribute `reviver` on the following recover event.
        private void OnPlayerRevive(BasePlayer reviver, BasePlayer player)
        {
            if (IsRealPlayer(reviver) && IsRealPlayer(player)) _lastReviver[player.userID] = reviver.userID;
        }

        // Current uMod name is OnPlayerRecovered; older builds call OnPlayerRecover. Both are
        // handled and de-duplicated. Some builds also call it on death, so the state is
        // re-checked on the next frame.
        private void OnPlayerRecovered(BasePlayer player) { HandleRecovered(player); }

        private object OnPlayerRecover(BasePlayer player) { HandleRecovered(player); return null; }

        private void HandleRecovered(BasePlayer player)
        {
            try
            {
                if (!_configOk || !IsRealPlayer(player) || !Relevant(player.userID)) return;
                float now = Time.realtimeSinceStartup;
                float last;
                if (_lastRecovered.TryGetValue(player.userID, out last) && now - last < 0.5f) return;
                _lastRecovered[player.userID] = now;
                ulong id = player.userID;
                NextTick(() =>
                {
                    if (player == null || player.IsDead() || player.IsWounded()) return; // died / still down
                    ulong reviver;
                    _lastReviver.TryGetValue(id, out reviver);
                    _lastReviver.Remove(id);
                    var sb = new StringBuilder(96);
                    sb.Append("{\"type\":\"player_revived\",\"player\":");
                    AppendSteam(sb, id);
                    sb.Append(",\"reviver\":");
                    AppendOptSteam(sb, reviver);
                    sb.Append('}');
                    Emit(sb.ToString(), false);
                });
            }
            catch (Exception ex) { PrintError("OnPlayerRecovered: " + ex.Message); }
        }

        private void OnPlayerConnected(BasePlayer player)
        {
            try
            {
                if (!_configOk || !IsRealPlayer(player) || !Relevant(player.userID)) return;
                var sb = new StringBuilder(96);
                sb.Append("{\"type\":\"player_connected\",\"player\":");
                AppendSteam(sb, player.userID);
                sb.Append(",\"display_name\":");
                AppendOptString(sb, player.displayName, MaxNameBytes);
                sb.Append('}');
                Emit(sb.ToString(), false);
            }
            catch (Exception ex) { PrintError("OnPlayerConnected: " + ex.Message); }
        }

        private void OnPlayerDisconnected(BasePlayer player, string reason)
        {
            try
            {
                if (!_configOk || !IsRealPlayer(player)) return;
                _lastReviver.Remove(player.userID);
                _lastRecovered.Remove(player.userID);
                if (!Relevant(player.userID)) return;
                var sb = new StringBuilder(64);
                sb.Append("{\"type\":\"player_disconnected\",\"player\":");
                AppendSteam(sb, player.userID);
                sb.Append('}');
                Emit(sb.ToString(), false);
            }
            catch (Exception ex) { PrintError("OnPlayerDisconnected: " + ex.Message); }
        }

        /// <summary>Emit team_eliminated once per round when every rostered member is dead.</summary>
        private void CheckElimination(ulong victim)
        {
            if (_match == null || !_match.RoundActive) return;
            Team team = _match.TeamOf(victim);
            if (team == null) return;
            _match.DeadThisRound.Add(victim);
            if (_match.EliminatedThisRound.Contains(team.Key)) return;
            for (int i = 0; i < team.Players.Count; i++)
                if (!_match.DeadThisRound.Contains(team.Players[i])) return;
            _match.EliminatedThisRound.Add(team.Key);
            var sb = new StringBuilder(64);
            sb.Append("{\"type\":\"team_eliminated\",\"team_key\":");
            AppendString(sb, team.Key, MaxKeyBytes);
            sb.Append('}');
            Emit(sb.ToString(), false);
        }

        #endregion

        #region Match control (shared by commands and the plugin API)

        private static string NormFormat(string f)
        {
            switch ((f ?? "").Trim().ToLowerInvariant())
            {
                case "1v1": return "1v1";
                case "2v2": return "2v2";
                case "5v5": return "5v5";
                case "8v8": return "8v8";
                default: return "other";
            }
        }

        private static string NormRegion(string r)
        {
            switch ((r ?? "").Trim().ToLowerInvariant())
            {
                case "na": return "na";
                case "eu": return "eu";
                default: return "other";
            }
        }

        /// <summary>Parse "key[=Display Name]:steamid,steamid,..." into a team.</summary>
        private static bool TryParseTeam(string spec, out Team team, out string error)
        {
            team = null; error = null;
            if (string.IsNullOrEmpty(spec)) { error = "empty team spec"; return false; }
            int colon = spec.IndexOf(':');
            if (colon <= 0) { error = "team spec must look like key[=Name]:steamid,steamid (got '" + spec + "')"; return false; }
            string head = spec.Substring(0, colon);
            string ids = spec.Substring(colon + 1);
            string key = head, name = head;
            int eq = head.IndexOf('=');
            if (eq > 0) { key = head.Substring(0, eq).Trim(); name = head.Substring(eq + 1).Trim(); }
            if (key.Length == 0) { error = "empty team key"; return false; }
            var t = new Team { Key = key, Name = name.Length > 0 ? name : key };
            foreach (string part in ids.Split(new[] { ',' }, StringSplitOptions.RemoveEmptyEntries))
            {
                ulong id;
                if (!ulong.TryParse(part.Trim(), NumberStyles.None, CultureInfo.InvariantCulture, out id) || id < MinSteamId)
                { error = "invalid SteamID64 '" + part + "'"; return false; }
                if (!t.Players.Contains(id)) t.Players.Add(id);
            }
            if (t.Players.Count == 0) { error = "team '" + key + "' has no players"; return false; }
            if (t.Players.Count > MaxPlayersPerTeam) { error = "team '" + key + "' has too many players"; return false; }
            team = t;
            return true;
        }

        private string StartMatch(string format, string region, List<string> teamSpecs, string externalRef, string tournament)
        {
            if (!_configOk) return "telemetry is disabled (check config)";
            if (_match != null) return "a match is already active (" + _match.Key + "); end it first";
            if (teamSpecs == null || teamSpecs.Count < 2) return "need at least two teams";
            if (teamSpecs.Count > MaxTeams) return "too many teams";
            var teams = new List<Team>();
            var seen = new HashSet<ulong>();
            var keys = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (string spec in teamSpecs)
            {
                Team t; string err;
                if (!TryParseTeam(spec, out t, out err)) return err;
                if (!keys.Add(t.Key)) return "duplicate team key '" + t.Key + "'";
                foreach (ulong id in t.Players)
                    if (!seen.Add(id)) return "SteamID " + id + " is on more than one team";
                teams.Add(t);
            }
            string fmt = (string.IsNullOrEmpty(format) || format == "-" || format == "default") ? NormFormat(_cfg.DefaultFormat) : NormFormat(format);
            string reg = (string.IsNullOrEmpty(region) || region == "-" || region == "default") ? NormRegion(_cfg.Region) : NormRegion(region);

            _match = new MatchState
            {
                Key = NewEventId(), // globally unique UUID (UUIDv7-style), ADR-0011 / C-11
                Format = fmt,
                Region = reg,
                ExternalRef = string.IsNullOrEmpty(externalRef) ? null : externalRef,
                Tournament = string.IsNullOrEmpty(tournament) ? null : tournament,
                Teams = teams
            };
            var sb = new StringBuilder(512);
            sb.Append("{\"type\":\"match_started\",\"format\":\"").Append(fmt).Append("\",\"region\":\"").Append(reg).Append("\",\"teams\":[");
            for (int i = 0; i < teams.Count; i++)
            {
                if (i > 0) sb.Append(',');
                sb.Append("{\"team_key\":");
                AppendString(sb, teams[i].Key, MaxKeyBytes);
                sb.Append(",\"name\":");
                AppendString(sb, teams[i].Name, MaxNameBytes);
                sb.Append(",\"players\":[");
                for (int p = 0; p < teams[i].Players.Count; p++)
                {
                    if (p > 0) sb.Append(',');
                    AppendSteam(sb, teams[i].Players[p]);
                }
                sb.Append("]}");
            }
            sb.Append("],\"external_ref\":");
            AppendOptString(sb, _match.ExternalRef, MaxTextBytes);
            sb.Append(",\"tournament_name\":");
            AppendOptString(sb, _match.Tournament, MaxTextBytes);
            // F-19: map / level name as the server reports it; omitted when unknown (never guessed).
            string map = CurrentMapName();
            if (map != null)
            {
                sb.Append(",\"map\":");
                AppendString(sb, map, MaxTextBytes);
            }
            sb.Append('}');
            Emit(sb.ToString(), true);
            FlushSoon();
            return null;
        }

        private string StartRound()
        {
            if (_match == null) return "no active match";
            if (_match.RoundActive) return "round " + _match.Round + " is still active; end it first";
            _match.Round++;
            _match.RoundActive = true;
            _match.DeadThisRound.Clear();
            _match.EliminatedThisRound.Clear();
            Emit("{\"type\":\"round_started\",\"round\":" + _match.Round.ToString(CultureInfo.InvariantCulture) + "}", true);
            FlushSoon();
            return null;
        }

        private string EndRound(string winnerTeamKey)
        {
            if (_match == null) return "no active match";
            if (!_match.RoundActive) return "no active round";
            string winner = null;
            if (!string.IsNullOrEmpty(winnerTeamKey) && winnerTeamKey != "-")
            {
                Team t = _match.TeamByKey(winnerTeamKey);
                if (t == null) return "unknown team key '" + winnerTeamKey + "'";
                winner = t.Key;
            }
            var sb = new StringBuilder(96);
            sb.Append("{\"type\":\"round_ended\",\"round\":").Append(_match.Round.ToString(CultureInfo.InvariantCulture)).Append(",\"winner_team_key\":");
            AppendOptString(sb, winner, MaxKeyBytes);
            sb.Append('}');
            Emit(sb.ToString(), true);
            _match.RoundActive = false;
            FlushSoon();
            return null;
        }

        private string BuildMatchEnded(string winner, string reason)
        {
            var sb = new StringBuilder(96);
            sb.Append("{\"type\":\"match_ended\",\"winner_team_key\":");
            AppendOptString(sb, winner, MaxKeyBytes);
            sb.Append(",\"reason\":");
            AppendOptString(sb, reason, MaxTextBytes);
            sb.Append('}');
            return sb.ToString();
        }

        private string EndMatch(string winnerTeamKey, string reason)
        {
            if (_match == null) return "no active match";
            string winner = null;
            if (!string.IsNullOrEmpty(winnerTeamKey) && winnerTeamKey != "-")
            {
                Team t = _match.TeamByKey(winnerTeamKey);
                if (t == null) return "unknown team key '" + winnerTeamKey + "'";
                winner = t.Key;
            }
            if (_match.RoundActive) EndRound(null); // never leave a dangling round
            Emit(BuildMatchEnded(winner, string.IsNullOrEmpty(reason) ? "completed" : reason), true);
            _match = null;
            FlushSoon();
            return null;
        }

        #endregion

        #region Public plugin API (Interface.Call / plugin references)

        // Callable from CSL's tournament/arena plugin, e.g.
        //   Interface.Call("API_MatchStart", "5v5", "na", new[] { "A=Alpha:7656...,7656...", "B=Bravo:7656..." }, "8v8gg-123", "CSL Open");
        // Every method returns null on success or an error string (same convention as the
        // console commands) except the query methods.

        public string API_MatchStart(string format, string region, string[] teamSpecs, string externalRef, string tournamentName)
        {
            return StartMatch(format, region, teamSpecs != null ? new List<string>(teamSpecs) : null, externalRef, tournamentName);
        }

        public string API_RoundStart() { return StartRound(); }

        public string API_RoundEnd(string winnerTeamKey) { return EndRound(winnerTeamKey); }

        public string API_MatchEnd(string winnerTeamKey, string reason) { return EndMatch(winnerTeamKey, reason); }

        public bool API_IsMatchActive() { return _match != null; }

        public string API_GetMatchKey() { return _match != null ? _match.Key : null; }

        #endregion

        #region Commands

        private bool IsAuthorized(ConsoleSystem.Arg arg)
        {
            if (arg == null) return false;
            if (arg.Connection == null) return true; // server console / RCON
            BasePlayer p = arg.Player();
            return p != null && ((p.IsAdmin && p.net != null && p.net.connection != null && p.net.connection.authLevel >= 2) || permission.UserHasPermission(p.UserIDString, PermAdmin));
        }

        private bool IsAuthorized(BasePlayer p)
        {
            return p != null && ((p.IsAdmin && p.net != null && p.net.connection != null && p.net.connection.authLevel >= 2) || permission.UserHasPermission(p.UserIDString, PermAdmin));
        }

        private string Dispatch(string sub, string[] args)
        {
            // Separate named options from positional arguments.
            string ext = null, tournament = null, reason = null;
            var pos = new List<string>();
            foreach (string a in args)
            {
                if (a.StartsWith("ext=", StringComparison.Ordinal)) ext = a.Substring(4);
                else if (a.StartsWith("tournament=", StringComparison.Ordinal)) tournament = a.Substring(11);
                else if (a.StartsWith("reason=", StringComparison.Ordinal)) reason = a.Substring(7);
                else pos.Add(a);
            }
            switch (sub)
            {
                case "match.start":
                    if (pos.Count < 4) return "usage: csl.match.start <format|-> <region|-> <key[=Name]:steamid,...> <key[=Name]:steamid,...> [more teams] [ext=<ref>] [tournament=<name>]";
                    return StartMatch(pos[0], pos[1], pos.GetRange(2, pos.Count - 2), ext, tournament) ?? "match started: " + _match.Key;
                case "round.start":
                    return StartRound() ?? "round " + _match.Round + " started";
                case "round.end":
                    return EndRound(pos.Count > 0 ? pos[0] : null) ?? "round ended";
                case "match.end":
                    return EndMatch(pos.Count > 0 ? pos[0] : null, reason) ?? "match ended";
                case "status":
                    return Status();
                default:
                    return "unknown subcommand '" + sub + "'";
            }
        }

        private string Status()
        {
            var sb = new StringBuilder();
            sb.Append("enabled=").Append(_configOk);
            sb.Append(" queued=").Append(_configOk ? QueuedCount() : 0);
            sb.Append(" inflight=").Append(_inFlight);
            sb.Append(" dropped=").Append(_state != null ? _state.Dropped : 0);
            sb.Append(" next_seq=").Append(_nextSeq);
            if (_match != null) sb.Append(" match=").Append(_match.Key).Append(" round=").Append(_match.Round).Append(" round_active=").Append(_match.RoundActive);
            else sb.Append(" match=none");
            return sb.ToString();
        }

        [ConsoleCommand("csl.match.start")]
        private void CcMatchStart(ConsoleSystem.Arg arg) { RunConsole(arg, "match.start"); }

        [ConsoleCommand("csl.round.start")]
        private void CcRoundStart(ConsoleSystem.Arg arg) { RunConsole(arg, "round.start"); }

        [ConsoleCommand("csl.round.end")]
        private void CcRoundEnd(ConsoleSystem.Arg arg) { RunConsole(arg, "round.end"); }

        [ConsoleCommand("csl.match.end")]
        private void CcMatchEnd(ConsoleSystem.Arg arg) { RunConsole(arg, "match.end"); }

        [ConsoleCommand("csl.status")]
        private void CcStatus(ConsoleSystem.Arg arg) { RunConsole(arg, "status"); }

        [ConsoleCommand("csl.selftest")]
        private void CcSelfTest(ConsoleSystem.Arg arg)
        {
            if (!IsAuthorized(arg)) { arg.ReplyWith("no permission"); return; }
            arg.ReplyWith(SelfTest() ? "HMAC-SHA256 self-test passed" : "HMAC-SHA256 self-test FAILED");
        }

        private void RunConsole(ConsoleSystem.Arg arg, string sub)
        {
            if (!IsAuthorized(arg)) { arg.ReplyWith("no permission"); return; }
            string[] a = arg.Args ?? new string[0];
            arg.ReplyWith(Dispatch(sub, a));
        }

        // /csl match.start 5v5 na "A=Alpha:765...,765..." "B=Bravo:765..."   (same subcommands)
        [ChatCommand("csl")]
        private void ChatCsl(BasePlayer player, string command, string[] args)
        {
            if (!IsAuthorized(player)) { player.ChatMessage("CSL: no permission"); return; }
            if (args == null || args.Length == 0) { player.ChatMessage("CSL: " + Status()); return; }
            var rest = new string[args.Length - 1];
            Array.Copy(args, 1, rest, 0, rest.Length);
            player.ChatMessage("CSL: " + Dispatch(args[0], rest));
        }

        #endregion
    }
}
