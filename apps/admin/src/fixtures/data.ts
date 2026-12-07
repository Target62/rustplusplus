/**
 * DEV FIXTURES ONLY. Imported exclusively through `fixtures/adapter.ts`, which is loaded behind
 * the build-time constant `__FIXTURES__` (true only for `vite --mode fixtures`). It is dead-code
 * eliminated from production builds (verified by `scripts/check-no-fixtures.mjs`).
 */
import { kindsFor, titleFor } from './rules';
import type {
  AdminClipItem,
  AdminMatch,
  AdminTournament,
  AdminUser,
  Collection,
  GameServerInfo,
  ReviewStatus,
  StorageAnalytics,
  TelemetryEngineStats,
  TeamFormat,
} from '../api/contracts';

const HOUR = 3_600_000;

export function uuid(prefix: string, n: number): string {
  return `0192${prefix}-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
}

// Deterministic PRNG so screenshots are stable.
function rng(seed: number) {
  let s = seed >>> 0;
  return () => {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    return s / 4294967296;
  };
}

const PLAYERS = [
  'Vex',
  'Kestrel',
  'Nomad',
  'Ravn',
  'Halcyon',
  'Duskwalker',
  'Sable',
  'Marrow',
  'Tango',
  'Pyre',
  'Orbit',
  'Quill',
  'Gantry',
  'Mako',
  'Zephyr',
  'Lumen',
];
const TEAMS: [string, string][] = [
  ['Alpha Wolves', 'Bravo Squad'],
  ['Iron Saints', 'Night Owls'],
  ['Crimson Tide', 'Static Noise'],
  ['Hollow Point', 'Red Mesa'],
  ['Cold Front', 'Deadbolt'],
];
/** Generated poster (SVG data URL): no network, deterministic. Dev fixtures only. */
function thumbnailFor(kinds: { type: string }[], n: number): string {
  const hue = (n * 47) % 360;
  const label = (kinds[0]?.type ?? 'clip').replace('_', ' ').toUpperCase();
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 320 180">` +
    `<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1">` +
    `<stop offset="0" stop-color="hsl(${hue} 35% 22%)"/><stop offset="1" stop-color="#0a0d13"/>` +
    `</linearGradient></defs><rect width="320" height="180" fill="url(#g)"/>` +
    `<path d="M0 140 L90 90 L150 120 L230 60 L320 110 V180 H0Z" fill="hsl(${hue} 30% 12%)" opacity=".8"/>` +
    `<circle cx="${60 + ((n * 37) % 200)}" cy="${50 + ((n * 23) % 60)}" r="6" fill="#e01e2b" opacity=".9"/>` +
    `<text x="14" y="168" fill="#9ca3af" font-family="sans-serif" font-size="13" letter-spacing="2">${label}</text>` +
    `</svg>`;
  return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
}

export interface FixtureWorld {
  now: number;
  tournaments: AdminTournament[];
  matches: AdminMatch[];
  items: AdminClipItem[];
  /**
   * Clips whose uploaded file failed the server's SHA-256 check (T2.9). The backend hides them
   * from the queue, collections and downloads; only `GET /v1/admin/clips/{id}` returns them.
   */
  quarantined: AdminClipItem[];
  users: AdminUser[];
  servers: GameServerInfo[];
  collections: Collection[];
  collectionItems: Map<string, string[]>;
}

export function buildWorld(now = Date.now()): FixtureWorld {
  const r = rng(7);
  const tournaments: AdminTournament[] = [
    {
      id: uuid('0070', 1),
      name: 'CSL Spring Cup',
      match_count: 0,
      created_at: now - 40 * 24 * HOUR,
    },
    { id: uuid('0070', 2), name: 'CSL NA Open', match_count: 0, created_at: now - 20 * 24 * HOUR },
    {
      id: uuid('0070', 3),
      name: 'CSL Winter Invitational',
      match_count: 0,
      created_at: now - 5 * 24 * HOUR,
    },
  ];
  const formats: TeamFormat[] = ['5v5', '2v2', '8v8', '1v1'];
  const matches: AdminMatch[] = TEAMS.flatMap((pair, i) =>
    [0, 1].map((k): AdminMatch => {
      const t = tournaments[(i + k) % tournaments.length];
      return {
        id: uuid('0a7c', i * 2 + k + 1),
        server_id: uuid('5e12', (i % 2) + 1),
        format: formats[(i + k) % formats.length] ?? '5v5',
        region: i % 2 === 0 ? 'eu' : 'na',
        tournament_id: t?.id ?? null,
        tournament_name: t?.name ?? null,
        external_ref: `8v8gg-${1200 + i * 2 + k}`,
        status: i === 0 && k === 0 ? 'live' : 'ended',
        started_at: now - (i * 2 + k + 1) * 9 * HOUR,
        ended_at: i === 0 && k === 0 ? null : now - (i * 2 + k) * 9 * HOUR - 2 * HOUR,
        teams: [
          { team_key: 'a', name: pair[0], score: Math.floor(r() * 12) },
          { team_key: 'b', name: pair[1], score: Math.floor(r() * 12) },
        ],
        clip_count: 0,
      };
    }),
  );

  const statuses: ReviewStatus[] = [
    'pending',
    'pending',
    'pending',
    'approved',
    'approved',
    'rejected',
    'needs_edit',
  ];

  const items: AdminClipItem[] = Array.from({ length: 64 }, (_, n): AdminClipItem => {
    const match = matches[Math.floor(r() * matches.length)] ?? matches[0];
    if (!match) throw new Error('fixtures: no matches');
    // Kinds and title respect the match format (no clutch / team wipe in 1v1, ...): see rules.ts.
    const kinds = kindsFor(n, match.format);
    const manual = kinds[0]?.type === 'manual';
    const score = manual ? null : Math.round((18 + r() * 80) * 10) / 10;
    const player = PLAYERS[Math.floor(r() * PLAYERS.length)] ?? 'Vex';
    const steam = String(76561198000000000n + BigInt(PLAYERS.indexOf(player) * 7919 + 1234));
    const created = now - Math.floor(r() * 9 * 24 * HOUR) - n * 60_000;
    const title = titleFor(kinds);
    const status = statuses[n % statuses.length] ?? 'pending';
    const verified = !manual && r() > 0.15;
    const w = n % 7 === 0 ? { w: 2560, h: 1440 } : { w: 1920, h: 1080 };
    const id = uuid('0c11', n + 1);
    const played = match.teams.reduce((a, t) => a + t.score, 0);
    const round = 1 + Math.floor(r() * Math.max(1, Math.min(9, played)));
    match.clip_count += 1;
    return {
      clip: {
        id,
        owner: uuid('00a1', PLAYERS.indexOf(player) + 1),
        created_at: created,
        title: `${title} · R${round}`,
        duration_ms: 9_000 + Math.floor(r() * 21_000),
        video: {
          codec: 'h264',
          width: w.w,
          height: w.h,
          fps: 60,
          bitrate_kbps: 20_000,
          encoder: 'NVIDIA NVENC H.264',
        },
        audio_tracks: [
          {
            index: 0,
            role: 'mix',
            codec: 'aac',
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 160,
          },
          {
            index: 1,
            role: 'game',
            codec: 'aac',
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 160,
          },
          {
            index: 2,
            role: 'voice',
            codec: 'opus',
            sample_rate: 48_000,
            channels: 1,
            bitrate_kbps: 64,
          },
        ],
        size_bytes: 12_000_000 + Math.floor(r() * 60_000_000),
        sha256: Array.from({ length: 64 }, () => '0123456789abcdef'[Math.floor(r() * 16)]).join(''),
        highlight: {
          id: uuid('041c', n + 1),
          player: steam,
          kinds,
          score: score ?? 0,
          window: { start_ms: created - 12_000, end_ms: created + 6_000 },
          peak_ms: created,
          event_ids: [uuid('0e01', n + 1)],
          match_id: match.id,
          round,
          source: manual ? { type: 'manual' } : { type: 'telemetry', verified },
          title,
        },
        match_context: {
          match_id: match.id,
          tournament_id: match.tournament_id ?? null,
          tournament_name: match.tournament_name ?? null,
          format: match.format,
          region: match.region,
          round,
          teams: match.teams.map((t) => t.name),
        },
        upload: { type: 'uploaded', uploaded_at: created + 4 * 60_000 },
        favorite: false,
        tags: [],
      },
      owner_steam_id: steam,
      owner_display_name: player,
      verified,
      review_status: status,
      review_note:
        status === 'needs_edit' ? 'Trim the first 2 seconds, audio clips at the start.' : null,
      // editors are users #1 (Jonas Keil) and #2 (Priya Anand); the name matches the id
      assigned_editor: n % 4 === 0 ? uuid('00e1', 1 + ((n / 4) % 2)) : null,
      assigned_editor_name: n % 4 === 0 ? ((n / 4) % 2 === 0 ? 'Jonas Keil' : 'Priya Anand') : null,
      tournament_name: match.tournament_name ?? null,
      thumbnail_url: n % 9 === 8 ? null : thumbnailFor(kinds, n),
      // T2.9: most uploads are verified within a minute; a few are still queued for the
      // verifier, one hit a storage error (stays available but unverified).
      sha256_verification: n === 11 ? 'error' : n % 6 === 1 ? 'pending' : 'verified',
      // SEC-305 (dev fixtures): absent while the hash is pending; one understated, one unreadable.
      ...(n % 6 === 1
        ? {}
        : n === 5
          ? {
              contains_private_audio: true,
              file_audio_check: {
                outcome: 'checked' as const,
                contains_private_audio: true,
                declared_understates: true,
                unrecognised_tracks: 0,
              },
            }
          : {
              file_audio_check: {
                outcome: n === 8 ? ('beyond_scan_limit' as const) : ('checked' as const),
                contains_private_audio: n === 8 ? null : false,
                declared_understates: false,
                unrecognised_tracks: 0,
              },
            }),
    };
  });
  // Manual clips keep `highlight.score` 0 in the contract; the UI shows the score only for telemetry.
  items.sort((a, b) => b.clip.created_at - a.clip.created_at);

  for (const t of tournaments)
    t.match_count = matches.filter((m) => m.tournament_id === t.id).length;

  const users: AdminUser[] = [
    ['Mara Voss', 'admin'],
    ['Jonas Keil', 'editor'],
    ['Priya Anand', 'editor'],
    ...PLAYERS.slice(0, 7).map((p): [string, string] => [p, 'player']),
  ].map(([name, role], i): AdminUser => ({
    user_id: i === 0 ? uuid('00a0', 1) : i < 3 ? uuid('00e1', i) : uuid('00a1', i - 2),
    steam_id: String(76561198100000000n + BigInt(i * 104729)),
    display_name: name ?? 'user',
    avatar_url: null,
    roles:
      role === 'admin'
        ? ['player', 'editor', 'admin']
        : role === 'editor'
          ? ['player', 'editor']
          : ['player'],
    created_at: now - (30 - i) * 24 * HOUR,
    last_login_at: now - i * 5 * HOUR,
  }));

  const servers: GameServerInfo[] = [
    {
      server_id: uuid('5e12', 1),
      name: 'CSL EU-1',
      region: 'eu',
      active: true,
      created_at: now - 38 * 24 * HOUR,
      rotated_at: now - 6 * 24 * HOUR,
      last_seen_at: now - 40_000,
    },
    {
      server_id: uuid('5e12', 2),
      name: 'CSL NA-1',
      region: 'na',
      active: true,
      created_at: now - 38 * 24 * HOUR,
      rotated_at: null,
      last_seen_at: now - 3 * HOUR,
    },
    {
      server_id: uuid('5e12', 3),
      name: 'EU scrim (old)',
      region: 'eu',
      active: false,
      created_at: now - 60 * 24 * HOUR,
      rotated_at: null,
      last_seen_at: now - 20 * 24 * HOUR,
    },
  ];

  const collections: Collection[] = [
    {
      id: uuid('c011', 1),
      name: 'Spring Cup — Week 3 recap',
      description: 'Best plays from the group stage',
      created_by: uuid('00a0', 1),
      created_at: now - 2 * 24 * HOUR,
      item_count: 0,
    },
    {
      id: uuid('c011', 2),
      name: 'NA Open — Top 10 clutches',
      description: null,
      created_by: uuid('00e1', 1),
      created_at: now - 6 * 24 * HOUR,
      item_count: 0,
    },
  ];
  const collectionItems = new Map<string, string[]>([
    [
      collections[0]?.id ?? '',
      items
        .filter((i) => i.review_status === 'approved')
        .slice(0, 6)
        .map((i) => i.clip.id),
    ],
    [
      collections[1]?.id ?? '',
      items
        .filter((i) => i.clip.highlight?.kinds.some((k) => k.type === 'clutch'))
        .slice(0, 4)
        .map((i) => i.clip.id),
    ],
  ]);
  for (const c of collections) c.item_count = collectionItems.get(c.id)?.length ?? 0;

  // One quarantined clip, derived from a queue clip without touching the PRNG (stable shots).
  const quarantined: AdminClipItem[] = items.slice(2, 3).map((src) => ({
    ...src,
    clip: {
      ...src.clip,
      id: uuid('0c11', 0xbad),
      upload: { type: 'not_uploaded' },
      created_at: src.clip.created_at - 3 * HOUR,
    },
    review_status: 'pending',
    review_note: null,
    assigned_editor: null,
    assigned_editor_name: null,
    thumbnail_url: null,
    sha256_verification: 'mismatch',
    quarantined_at: src.clip.created_at - 2 * HOUR,
  }));

  return {
    now,
    tournaments,
    matches,
    items,
    quarantined,
    users,
    servers,
    collections,
    collectionItems,
  };
}

/** Dev-only fixture for `GET /v1/admin/stats/telemetry` (compiled out of release builds). */
export function buildTelemetryStats(w: FixtureWorld): TelemetryEngineStats {
  const servers = w.servers.slice(0, 3).map((s, i) => ({
    server_id: s.server_id,
    received: 48_210 - i * 9_000,
    accepted: 47_950 - i * 9_000,
    ignored_clock: i === 1 ? 4 : 0,
    ignored_stale: i === 1 ? 17 : 0,
    ignored_late: 12 + i,
    ignored_duplicate: 240 - i * 60,
    ignored_outside_match: 6,
    pending: 3 + i,
  }));
  const sum = (k: keyof TelemetryEngineStats['totals']) => servers.reduce((a, s) => a + s[k], 0);
  return {
    max_event_age_ms: 600_000,
    totals: {
      received: sum('received'),
      accepted: sum('accepted'),
      ignored_clock: sum('ignored_clock'),
      ignored_stale: sum('ignored_stale'),
      ignored_late: sum('ignored_late'),
      ignored_duplicate: sum('ignored_duplicate'),
      ignored_outside_match: sum('ignored_outside_match'),
      pending: sum('pending'),
    },
    servers,
    expired_matches: 2,
    state: {
      servers: servers.length,
      matches: 5,
      ended_matches: 2,
      scrims: 1,
      players: 84,
      pending: sum('pending'),
      buffered: 31,
      dedupe_ids: 1_240,
      bound_match_ids: 5,
      floors: servers.length,
    },
  };
}

export function buildStorage(w: FixtureWorld): StorageAnalytics {
  const r = rng(11);
  const days = Array.from({ length: 24 }, (_, i) => {
    const t = new Date(w.now - (23 - i) * 24 * HOUR).toISOString().slice(0, 10);
    const clips = i % 6 === 2 ? 0 : 2 + Math.floor(r() * 14 * (0.5 + i / 30));
    return { day: t, clips, bytes: clips * (28_000_000 + Math.floor(r() * 12_000_000)) };
  }).filter((d) => d.clips > 0);
  const total = w.items.reduce((a, i) => a + i.clip.size_bytes, 0);
  const by = (s: ReviewStatus) => {
    const xs = w.items.filter((i) => i.review_status === s);
    return {
      review_status: s,
      clips: xs.length,
      bytes: xs.reduce((a, i) => a + i.clip.size_bytes, 0),
    };
  };
  const perUser = new Map<
    string,
    { user_id: string; display_name: string; clips: number; bytes: number }
  >();
  for (const i of w.items) {
    const u = perUser.get(i.owner_steam_id) ?? {
      user_id: i.clip.owner ?? i.owner_steam_id,
      display_name: i.owner_display_name,
      clips: 0,
      bytes: 0,
    };
    u.clips += 1;
    u.bytes += i.clip.size_bytes;
    perUser.set(i.owner_steam_id, u);
  }
  return {
    total_clips: w.items.length + 3,
    uploaded_clips: w.items.length,
    total_bytes: total,
    verified_clips: w.items.filter((i) => i.verified).length,
    uploads_in_progress: 2,
    uploads_aborted: 1,
    by_review_status: (['pending', 'approved', 'needs_edit', 'rejected'] as ReviewStatus[]).map(by),
    top_users: [...perUser.values()].sort((a, b) => b.bytes - a.bytes).slice(0, 8),
    by_day: days,
    sha256_pending: 3,
    sha256_oldest_pending_at: w.now - 12 * 60_000,
  };
}
