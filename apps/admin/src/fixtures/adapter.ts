/**
 * DEV FIXTURES ONLY — a `fetch` replacement serving the admin API from in-memory fixtures.
 * Loaded only when `__FIXTURES__` is true (`vite --mode fixtures`); tree-shaken from production.
 *
 * Fixture sign-in: the refresh token `fixture-refresh-<role>` (role = admin | editor | player)
 * is accepted by `/v1/auth/refresh`, which lets screenshots skip the interactive device flow.
 */
import type {
  AdminClipItem,
  Me,
  MonitoringCredentialSummary,
  ReviewStatus,
  Role,
  TokenPair,
} from '../api/contracts';
import { buildStorage, buildTelemetryStats, buildWorld, uuid, type FixtureWorld } from './data';

const world: FixtureWorld = buildWorld();
let polls = 0;
let secretCounter = 0;
const DAY = 86_400_000;
// Dev-only mock (fixture mode, compiled out of release builds): monitoring credentials.
const monitoring: MonitoringCredentialSummary[] = [
  {
    id: uuid('0a01', 2),
    name: 'alerts poller (cron on ops-1)',
    status: 'active',
    created_at: Date.now() - 80 * DAY,
    created_by: uuid('0a02', 1),
    created_by_name: 'Ops Admin',
    expires_at: Date.now() + 10 * DAY,
    last_used_at: Date.now() - 60_000,
    last_used_ip: '2001:db8::7',
  },
  {
    id: uuid('0a01', 1),
    name: 'old poller',
    status: 'revoked',
    created_at: Date.now() - 120 * DAY,
    created_by: null,
    expires_at: Date.now() - 30 * DAY,
    revoked_at: Date.now() - 80 * DAY,
  },
];
let collectionCounter = 0;

function json(status: number, body: unknown, headers: Record<string, string> = {}): Response {
  return new Response(status === 204 ? null : JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json', ...headers },
  });
}
const err = (status: number, code: string, message: string) => json(status, { code, message });

function roleOf(token: string | null): 'admin' | 'editor' | 'player' | null {
  const m = /^fixture-access-(admin|editor|player)/.exec(token ?? '');
  return (m?.[1] as 'admin' | 'editor' | 'player' | undefined) ?? null;
}

function pair(role: string): TokenPair {
  return {
    access_token: `fixture-access-${role}-${Math.random().toString(36).slice(2, 8)}`,
    access_expires_at: Date.now() + 15 * 60_000,
    refresh_token: `fixture-refresh-${role}`,
  };
}

function meFor(role: 'admin' | 'editor' | 'player'): Me {
  const base = world.users[role === 'admin' ? 0 : role === 'editor' ? 1 : 5];
  const roles: Role[] =
    role === 'admin'
      ? ['player', 'editor', 'admin']
      : role === 'editor'
        ? ['player', 'editor']
        : ['player'];
  return {
    user_id: base?.user_id ?? uuid('00a0', 1),
    steam_id: base?.steam_id ?? '76561198100000000',
    display_name: base?.display_name ?? 'Fixture User',
    avatar_url: null,
    roles,
    csl_account: null,
  };
}

function paginate<T>(items: T[], cursor: string | null, limit: number) {
  const start = cursor ? Number(atob(cursor)) : 0;
  const slice = items.slice(start, start + limit);
  const next = start + limit < items.length ? btoa(String(start + limit)) : null;
  return { items: slice, next_cursor: next };
}

function filterQueue(p: URLSearchParams): AdminClipItem[] {
  const num = (k: string) => (p.get(k) === null ? null : Number(p.get(k)));
  let xs = [...world.items];
  const t = p.get('tournament');
  if (t)
    xs = xs.filter(
      (i) =>
        i.clip.match_context?.tournament_id === t ||
        i.tournament_name?.toLowerCase().includes(t.toLowerCase()),
    );
  const m = p.get('match');
  if (m) xs = xs.filter((i) => i.clip.match_context?.match_id === m);
  const team = p.get('team');
  if (team)
    xs = xs.filter((i) =>
      i.clip.match_context?.teams.some((n) => n.toLowerCase().includes(team.toLowerCase())),
    );
  const player = p.get('player');
  if (player)
    xs = xs.filter(
      (i) =>
        i.owner_steam_id === player ||
        i.owner_display_name.toLowerCase().includes(player.toLowerCase()),
    );
  const kind = p.get('kind');
  if (kind) xs = xs.filter((i) => i.clip.highlight?.kinds.some((k) => k.type === kind));
  const min = num('min_score');
  if (min !== null) xs = xs.filter((i) => (i.clip.highlight?.score ?? 0) >= min);
  const st = p.get('status');
  if (st) xs = xs.filter((i) => i.review_status === st);
  const v = p.get('verified');
  if (v) xs = xs.filter((i) => i.verified === (v === 'true'));
  const sha = p.get('sha256_verification');
  if (sha) xs = xs.filter((i) => (i.sha256_verification ?? 'pending') === sha);
  const from = num('created_from');
  if (from !== null) xs = xs.filter((i) => i.clip.created_at >= from);
  const to = num('created_to');
  if (to !== null) xs = xs.filter((i) => i.clip.created_at < to);
  const sort = p.get('sort') ?? 'newest';
  xs.sort((a, b) =>
    sort === 'score'
      ? (b.clip.highlight?.score ?? 0) - (a.clip.highlight?.score ?? 0)
      : sort === 'oldest'
        ? a.clip.created_at - b.clip.created_at
        : b.clip.created_at - a.clip.created_at,
  );
  return xs;
}

function findItem(id: string): AdminClipItem | undefined {
  return (
    world.items.find((i) => i.clip.id === id) ?? world.quarantined.find((i) => i.clip.id === id)
  );
}

function collectionDetail(id: string) {
  const c = world.collections.find((x) => x.id === id);
  if (!c) return null;
  const ids = world.collectionItems.get(id) ?? [];
  c.item_count = ids.length;
  return {
    collection: c,
    items: ids.map((cid) => findItem(cid)).filter((i): i is AdminClipItem => i !== undefined),
  };
}

async function route(req: Request): Promise<Response> {
  const url = new URL(req.url, window.location.origin);
  const path = url.pathname;
  const method = req.method;
  const p = url.searchParams;
  const body = (): Promise<Record<string, unknown>> =>
    req.text().then((t) => (t ? (JSON.parse(t) as Record<string, unknown>) : {}));

  // ---- public auth
  if (path === '/v1/auth/device' && method === 'POST') {
    polls = 0;
    return json(200, {
      device_code: 'dc_fixture',
      user_code: 'WXYZ-1234',
      verification_url: `${window.location.origin}/admin/`,
      expires_in_s: 600,
      poll_interval_s: 1,
    });
  }
  if (path === '/v1/auth/device/token' && method === 'POST') {
    polls += 1;
    // ADR-0011: slow_down is a 200 body that carries the new interval.
    if (polls === 3) return json(200, { status: 'slow_down', interval_s: 2 });
    if (polls < 5) return json(200, { status: 'pending' });
    return json(200, { status: 'complete', tokens: pair('admin') });
  }
  if (path === '/v1/auth/refresh' && method === 'POST') {
    const b = await body();
    const m = /^fixture-refresh-(admin|editor|player)$/.exec(String(b.refresh_token));
    return m?.[1] ? json(200, pair(m[1])) : err(401, 'unauthorized', 'invalid refresh token');
  }

  // ---- authenticated
  const role = roleOf(req.headers.get('Authorization')?.replace(/^Bearer /, '') ?? null);
  if (!role) return err(401, 'unauthorized', 'missing or invalid token');
  if (path === '/v1/auth/logout') return json(204, null);
  if (path === '/v1/me') return json(200, meFor(role));
  if (role === 'player') return err(403, 'forbidden', 'editor role required');

  if (path === '/v1/admin/highlights') {
    const limit = Number(p.get('limit') ?? 50);
    return json(200, paginate(filterQueue(p), p.get('cursor'), limit));
  }
  let m = /^\/v1\/clips\/([^/]+)$/.exec(path);
  if (m?.[1] && method === 'GET') {
    const it = findItem(m[1]);
    return it ? json(200, it.clip) : err(404, 'not_found', 'clip not found');
  }
  m = /^\/v1\/admin\/clips\/([^/]+)$/.exec(path);
  if (m?.[1] && method === 'GET') {
    const it = findItem(m[1]);
    return it ? json(200, it) : err(404, 'not_found', 'clip not found');
  }
  m = /^\/v1\/admin\/clips\/([^/]+)\/(download|review|assign)$/.exec(path);
  if (m?.[1]) {
    const it = findItem(m[1]);
    if (!it) return err(404, 'not_found', 'clip not found');
    if (it.quarantined_at != null) {
      // API.md "Upload integrity": no download, review or assignment of a quarantined clip.
      return json(409, {
        code: 'conflict',
        message: 'clip is quarantined (content did not match its sha256)',
        reason: 'quarantined',
      });
    }
    if (m[2] === 'download') {
      return json(200, {
        url: `${window.location.origin}/admin/__fixture_video__/${it.clip.id}.mp4`,
        expires_at: Date.now() + 10 * 60_000,
      });
    }
    const b = await body();
    if (m[2] === 'review') {
      it.review_status = b.status as ReviewStatus;
      it.review_note = (b.note as string | null) ?? null;
    } else {
      if (role !== 'admin') return err(403, 'forbidden', 'admin role required');
      it.assigned_editor = b.editor_user_id as string;
    }
    return json(200, it);
  }

  if (path === '/v1/admin/collections' && method === 'GET') {
    world.collections.forEach((c) => (c.item_count = world.collectionItems.get(c.id)?.length ?? 0));
    return json(200, { items: world.collections, next_cursor: null });
  }
  if (path === '/v1/admin/collections' && method === 'POST') {
    const b = await body();
    const c = {
      id: uuid('c011', 100 + ++collectionCounter),
      name: String(b.name),
      description: (b.description as string | null) ?? null,
      created_by: meFor(role).user_id,
      created_at: Date.now(),
      item_count: 0,
    };
    world.collections.push(c);
    world.collectionItems.set(c.id, []);
    return json(201, c);
  }
  m = /^\/v1\/admin\/collections\/([^/]+)\/items\/([^/]+)$/.exec(path);
  if (m?.[1] && m[2] && method === 'DELETE') {
    const list = world.collectionItems.get(m[1]);
    if (!list || !list.includes(m[2])) return err(404, 'not_found', 'item not in collection');
    world.collectionItems.set(
      m[1],
      list.filter((x) => x !== m?.[2]),
    );
    return json(204, null);
  }
  m = /^\/v1\/admin\/collections\/([^/]+)(\/items)?$/.exec(path);
  if (m?.[1]) {
    const cid = m[1];
    const col = world.collections.find((x) => x.id === cid);
    if (!m[2] && method === 'PATCH') {
      if (!col) return err(404, 'not_found', 'collection not found');
      const b = await body();
      if (typeof b.name === 'string') {
        if (!b.name.trim()) return err(400, 'validation_failed', 'name must not be empty');
        col.name = b.name.trim();
      }
      if ('description' in b) col.description = (b.description as string | null) ?? null;
      return json(200, col);
    }
    if (!m[2] && method === 'DELETE') {
      if (!col) return err(404, 'not_found', 'collection not found');
      world.collections.splice(world.collections.indexOf(col), 1);
      world.collectionItems.delete(cid);
      return json(204, null);
    }
    if (m[2] && method === 'PUT') {
      const list = world.collectionItems.get(cid);
      if (!list || !col) return err(404, 'not_found', 'collection not found');
      const ids = ((await body()).clip_ids as string[] | undefined) ?? [];
      if (ids.length !== list.length || ids.some((x) => !list.includes(x))) {
        return err(400, 'validation_failed', 'clip_ids must be a permutation of the items');
      }
      world.collectionItems.set(cid, ids);
      return json(200, collectionDetail(cid));
    }
    if (m[2] && method === 'POST') {
      const b = await body();
      const list = world.collectionItems.get(m[1]);
      const c = world.collections.find((x) => x.id === m?.[1]);
      if (!list || !c) return err(404, 'not_found', 'collection not found');
      if (!world.items.some((i) => i.clip.id === String(b.clip_id)))
        return err(404, 'not_found', 'clip not found'); // unknown or quarantined (API.md)
      if (list.includes(String(b.clip_id)))
        return err(409, 'conflict', 'clip already in collection');
      list.push(String(b.clip_id));
      c.item_count = list.length;
      return json(201, c);
    }
    const d = collectionDetail(m[1]);
    return d ? json(200, d) : err(404, 'not_found', 'collection not found');
  }

  if (
    role !== 'admin' &&
    (path === '/v1/admin/storage' ||
      path.startsWith('/v1/admin/servers') ||
      path.startsWith('/v1/admin/monitoring-credentials') ||
      path.startsWith('/v1/admin/stats') ||
      path.startsWith('/v1/admin/users'))
  ) {
    return err(403, 'forbidden', 'admin role required');
  }
  if (path === '/v1/admin/storage') return json(200, buildStorage(world));
  if (path === '/v1/admin/stats/telemetry') return json(200, buildTelemetryStats(world));
  if (path === '/v1/admin/monitoring-credentials' && method === 'GET') {
    return json(200, monitoring);
  }
  if (path === '/v1/admin/monitoring-credentials' && method === 'POST') {
    const b = await body();
    const days = typeof b.expires_in_days === 'number' ? b.expires_in_days : 90;
    const id = uuid('0a01', monitoring.length + 1);
    const credential: MonitoringCredentialSummary = {
      id,
      name: String(b.name),
      status: 'active',
      created_at: Date.now(),
      created_by: uuid('0a02', 1),
      created_by_name: 'Fixture Admin',
      expires_at: Date.now() + days * DAY,
    };
    monitoring.unshift(credential);
    return json(201, {
      credential,
      token: `csl_mon_${id.replaceAll('-', '')}.FIXTURExONLYxNOTxAxREALxSECRETxxxxxxxxxxxxx`,
    });
  }
  m = /^\/v1\/admin\/monitoring-credentials\/([^/]+)$/.exec(path);
  if (m?.[1] && method === 'DELETE') {
    const c = monitoring.find((x) => x.id === m?.[1]);
    if (!c) return err(404, 'not_found', 'credential not found');
    if (c.status === 'active') {
      c.status = 'revoked';
      c.revoked_at = Date.now();
    }
    return json(204, null);
  }
  if (path === '/v1/admin/servers' && method === 'GET') return json(200, world.servers);
  if (path === '/v1/admin/servers' && method === 'POST') {
    const b = await body();
    const id = uuid('5e12', world.servers.length + 1);
    world.servers.push({
      server_id: id,
      name: String(b.name),
      region: b.region as 'na' | 'eu' | 'other',
      active: true,
      created_at: Date.now(),
      rotated_at: null,
      last_seen_at: null,
    });
    secretCounter += 1;
    return json(201, {
      server_id: id,
      secret: `fixtureSecretDoNotUse${String(secretCounter).padStart(22, '0')}`,
    });
  }
  m = /^\/v1\/admin\/servers\/([^/]+)(\/rotate)?$/.exec(path);
  if (m?.[1]) {
    const s = world.servers.find((x) => x.server_id === m?.[1]);
    if (!s) return err(404, 'not_found', 'server not found');
    if (m[2]) {
      s.rotated_at = Date.now();
      secretCounter += 1;
      return json(200, {
        server_id: s.server_id,
        secret: `fixtureSecretDoNotUse${String(secretCounter).padStart(22, '0')}`,
      });
    }
    s.active = false;
    return json(204, null);
  }
  if (path === '/v1/admin/users' && method === 'GET') {
    const q = (p.get('query') ?? '').toLowerCase();
    const xs = world.users.filter(
      (u) => !q || u.display_name.toLowerCase().includes(q) || u.steam_id.includes(q),
    );
    return json(200, { items: xs, next_cursor: null });
  }
  m = /^\/v1\/admin\/users\/([^/]+)\/roles$/.exec(path);
  const roleUserId = m?.[1];
  if (roleUserId && method === 'POST') {
    const u = world.users.find((x) => x.user_id === roleUserId);
    if (!u) return err(404, 'not_found', 'user not found');
    u.roles = (await body()).roles as Role[];
    return json(200, u);
  }
  if (path === '/v1/admin/tournaments')
    return json(200, { items: world.tournaments, next_cursor: null });
  if (path === '/v1/admin/matches') {
    const t = p.get('tournament');
    const s = p.get('status');
    const xs = world.matches.filter((x) => (!t || x.tournament_id === t) && (!s || x.status === s));
    return json(200, { items: xs, next_cursor: null });
  }
  return err(404, 'not_found', `fixture adapter: no route for ${method} ${path}`);
}

/** Drop-in `fetch` with a little latency so loading states are visible. */
export const fixtureFetch: typeof fetch = async (input, init) => {
  const req = new Request(input, init);
  await new Promise((r) => setTimeout(r, 140));
  return route(req);
};
