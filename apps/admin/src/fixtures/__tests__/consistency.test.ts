import { describe, expect, it } from 'vitest';
import type { HighlightKind } from '../../api/contracts';
import { buildWorld } from '../data';
import { kindViolations, kindsFor, teamSize, titleFor } from '../rules';

const FORMATS = ['1v1', '2v2', '5v5', '8v8', 'other'] as const;

describe('dev fixtures respect the game rules (F-09c)', () => {
  const world = buildWorld(1_800_000_000_000);

  it('covers every format (so the rules are exercised)', () => {
    const formats = new Set(world.items.map((i) => i.clip.match_context?.format));
    expect(formats.has('1v1')).toBe(true);
    expect(formats.size).toBeGreaterThanOrEqual(4);
  });

  it('every clip is consistent with its match format', () => {
    for (const i of world.items) {
      const fmt = i.clip.match_context?.format ?? 'other';
      const kinds = i.clip.highlight?.kinds ?? [];
      expect(kindViolations(kinds, fmt), `${i.clip.id} ${fmt}`).toEqual([]);
    }
  });

  it('1v1 matches never have a clutch, team wipe or multi-kill', () => {
    const solo = world.items.filter((i) => i.clip.match_context?.format === '1v1');
    expect(solo.length).toBeGreaterThan(0);
    for (const i of solo) {
      for (const k of i.clip.highlight?.kinds ?? []) {
        expect(['clutch', 'team_wipe', 'multi_kill']).not.toContain(k.type);
      }
    }
  });

  it('clutch opponents and multi-kill counts never exceed the enemy team size', () => {
    for (const i of world.items) {
      const size = teamSize(i.clip.match_context?.format ?? 'other');
      for (const k of i.clip.highlight?.kinds ?? []) {
        if (k.type === 'clutch') expect(k.opponents).toBeLessThanOrEqual(size);
        if (k.type === 'multi_kill') expect(k.count).toBeLessThanOrEqual(size);
        if (k.type === 'team_wipe') expect(k.team_size).toBe(size);
      }
    }
  });

  it('titles are derived from the kinds', () => {
    for (const i of world.items) {
      const h = i.clip.highlight;
      expect(h?.title).toBe(titleFor(h?.kinds ?? []));
      const t = h?.title ?? '';
      const kinds = h?.kinds ?? [];
      if (/Triple kill/.test(t)) expect(kinds).toContainEqual({ type: 'multi_kill', count: 3 });
      if (/clutch/.test(t)) expect(kinds.some((k) => k.type === 'clutch')).toBe(true);
      if (/Team wipe/.test(t)) expect(kinds.some((k) => k.type === 'team_wipe')).toBe(true);
    }
  });

  it('rounds do not exceed the rounds played', () => {
    for (const i of world.items) {
      const m = world.matches.find((x) => x.id === i.clip.match_context?.match_id);
      const played = (m?.teams ?? []).reduce((a, t) => a + t.score, 0);
      expect(i.clip.match_context?.round ?? 1).toBeLessThanOrEqual(Math.max(1, played));
    }
  });

  it('kindsFor never returns an invalid combination for any format or index', () => {
    for (const f of FORMATS) {
      for (let n = 0; n < 40; n += 1) {
        expect(kindViolations(kindsFor(n, f), f), `${f} #${n}`).toEqual([]);
      }
    }
  });

  it('the validator itself catches the classic inconsistencies', () => {
    const bad: [HighlightKind, string][] = [
      [{ type: 'clutch', opponents: 3 }, '1v1'],
      [{ type: 'clutch', opponents: 3 }, '2v2'],
      [{ type: 'team_wipe', team_size: 5 }, '1v1'],
      [{ type: 'team_wipe', team_size: 5 }, '2v2'],
      [{ type: 'multi_kill', count: 3 }, '2v2'],
    ];
    for (const [k, f] of bad) {
      expect(
        kindViolations([k], f as (typeof FORMATS)[number]).length,
        `${k.type} in ${f}`,
      ).toBeGreaterThan(0);
    }
  });
});

describe('dev fixtures model upload integrity like the backend (T2.9, F-40)', () => {
  const world = buildWorld(1_800_000_000_000);

  it('queue clips carry a verification state, mostly verified', () => {
    const states = world.items.map((i) => i.sha256_verification);
    expect(new Set(states)).toEqual(new Set(['verified', 'pending', 'error']));
    expect(states.filter((s) => s === 'verified').length).toBeGreaterThan(world.items.length / 2);
    expect(world.items.every((i) => i.quarantined_at == null)).toBe(true);
  });

  it('quarantined clips are kept out of the queue, deleted and dated', () => {
    expect(world.quarantined.length).toBeGreaterThan(0);
    for (const q of world.quarantined) {
      expect(q.sha256_verification).toBe('mismatch');
      expect(q.quarantined_at).toEqual(expect.any(Number));
      expect(q.clip.upload).toEqual({ type: 'not_uploaded' });
      expect(world.items.some((i) => i.clip.id === q.clip.id)).toBe(false);
    }
  });
});
