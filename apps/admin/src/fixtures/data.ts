/**
 * DEV FIXTURES ONLY. Imported exclusively through `fixtures/adapter.ts`, which is loaded behind
 * the build-time constant `__FIXTURES__` (true only for `vite --mode fixtures`). It is dead-code
 * eliminated from production builds (verified by `scripts/check-no-fixtures.mjs`).
 */
import type {
  AdminClipItem,
  AdminMatch,
  AdminTournament,
  AdminUser,
  Collection,
  GameServerInfo,
  HighlightKind,
  ReviewStatus,
  StorageAnalytics,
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
const TITLES: Record<string, string[]> = {
  multi_kill: ['Triple kill', 'Quad kill', 'Double kill', 'Penta spray'],
  clutch: ['Clutch', '1v3 clutch', '1v2 clutch'],
  team_wipe: ['Team wipe', 'Full squad wipe'],
  long_shot: ['Long shot', 'Cross-map snipe'],
  kill_streak: ['Kill streak', 'Unstoppable run'],
  headshot: ['Headshot', 'One-tap'],
  round_win: ['Round winner'],
  manual: ['Manual clip'],
};

export interface FixtureWorld {
  now: number;
  tournaments: AdminTournament[];
  matches: AdminMatch[];
  items: AdminClipItem[];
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

  const kindPool: HighlightKind[][] = [
    [
      { type: 'multi_kill', count: 3 },
      { type: 'clutch', opponents: 3 },
    ],
    [{ type: 'multi_kill', count: 2 }],
    [{ type: 'team_wipe', team_size: 5 }],
    [{ type: 'long_shot', distance_m: 212.5 }, { type: 'headshot' }],
    [{ type: 'kill_streak', count: 6 }],
    [{ type: 'clutch', opponents: 2 }, { type: 'round_win' }],
    [{ type: 'multi_kill', count: 4 }, { type: 'headshot' }, { type: 'long_shot', distance_m: 96 }],
    [{ type: 'manual' }],
    [{ type: 'headshot' }],
  ];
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
    const kinds = kindPool[n % kindPool.length] ?? [];
    const manual = kinds[0]?.type === 'manual';
    const score = manual ? null : Math.round((18 + r() * 80) * 10) / 10;
    const player = PLAYERS[Math.floor(r() * PLAYERS.length)] ?? 'Vex';
    const steam = String(76561198000000000n + BigInt(PLAYERS.indexOf(player) * 7919 + 1234));
    const created = now - Math.floor(r() * 9 * 24 * HOUR) - n * 60_000;
    const titles = TITLES[kinds[0]?.type ?? 'manual'] ?? ['Highlight'];
    const title = titles[n % titles.length] ?? 'Highlight';
    const status = statuses[n % statuses.length] ?? 'pending';
    const verified = !manual && r() > 0.15;
    const w = n % 7 === 0 ? { w: 2560, h: 1440 } : { w: 1920, h: 1080 };
    const id = uuid('0c11', n + 1);
    const round = 1 + Math.floor(r() * 9);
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
          title: `${title}${kinds[1]?.type === 'clutch' ? ' · clutch' : ''}`,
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
      assigned_editor: n % 4 === 0 ? uuid('00e1', 1 + (n % 2)) : null,
      tournament_name: match.tournament_name ?? null,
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

  return { now, tournaments, matches, items, users, servers, collections, collectionItems };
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
  };
}
