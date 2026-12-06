import { describe, expect, it } from 'vitest';
import type { AdminClipItem } from '../../../api/contracts';
import {
  DEFAULT_FILTERS,
  activeFilterCount,
  parseFilters,
  serializeFilters,
  toApiQuery,
  withinDateRange,
} from '../filters';

const MATCH = '01920000-0000-7000-8000-000000000a7c';

describe('filters <-> URL', () => {
  it('empty URL gives defaults; defaults serialise to an empty URL', () => {
    expect(parseFilters(new URLSearchParams())).toEqual(DEFAULT_FILTERS);
    expect(serializeFilters(DEFAULT_FILTERS).toString()).toBe('');
  });

  it('round-trips every field', () => {
    const f = {
      tournament: 'CSL Spring Cup',
      match: MATCH,
      team: 'Alpha',
      player: '76561198012345678',
      kind: 'clutch' as const,
      minScore: 70,
      status: 'needs_edit' as const,
      verified: 'yes' as const,
      from: '2026-12-01',
      to: '2026-12-06',
      sort: 'score' as const,
      view: 'grid' as const,
    };
    const url = serializeFilters(f);
    expect(parseFilters(new URLSearchParams(url.toString()))).toEqual(f);
    expect(url.get('min_score')).toBe('70');
    expect(url.get('status')).toBe('needs_edit');
  });

  it('drops invalid values instead of throwing', () => {
    const f = parseFilters(
      new URLSearchParams(
        `status=bogus&kind=nope&min_score=abc&sort=sideways&from=yesterday&match=123&view=cards&verified=maybe`,
      ),
    );
    expect(f).toEqual(DEFAULT_FILTERS);
  });

  it('clamps nothing silently: out-of-range min_score is rejected', () => {
    expect(parseFilters(new URLSearchParams('min_score=101')).minScore).toBeNull();
    expect(parseFilters(new URLSearchParams('min_score=-1')).minScore).toBeNull();
    expect(parseFilters(new URLSearchParams('min_score=0')).minScore).toBe(0);
  });

  it('maps to the backend query (only server-side filters, default status omitted)', () => {
    const q = toApiQuery({
      ...DEFAULT_FILTERS,
      match: MATCH,
      kind: 'multi_kill',
      minScore: 50,
      status: 'pending',
      verified: 'no',
      from: '2026-12-01',
      sort: 'oldest',
    });
    expect(q).toMatchObject({
      match: MATCH,
      kind: 'multi_kill',
      min_score: 50,
      status: 'pending',
      verified: false,
      sort: 'oldest',
    });
    expect(q).not.toHaveProperty('from');
    expect(toApiQuery(DEFAULT_FILTERS).status).toBeUndefined();
    expect(toApiQuery(DEFAULT_FILTERS).verified).toBeUndefined();
  });

  it('counts active filters (sort/view are not filters)', () => {
    expect(activeFilterCount(DEFAULT_FILTERS)).toBe(0);
    expect(
      activeFilterCount({
        ...DEFAULT_FILTERS,
        sort: 'score',
        view: 'grid',
        team: 'x',
        minScore: 0,
      }),
    ).toBe(2);
  });
});

describe('date range (client side, UTC, inclusive)', () => {
  const at = (iso: string) => ({ clip: { created_at: Date.parse(iso) } }) as AdminClipItem;
  it('includes the whole `to` day', () => {
    const r = { from: '2026-12-02', to: '2026-12-03' };
    expect(withinDateRange(at('2026-12-01T23:59:59Z'), r)).toBe(false);
    expect(withinDateRange(at('2026-12-02T00:00:00Z'), r)).toBe(true);
    expect(withinDateRange(at('2026-12-03T23:59:59Z'), r)).toBe(true);
    expect(withinDateRange(at('2026-12-04T00:00:00Z'), r)).toBe(false);
  });
  it('open ended ranges', () => {
    expect(withinDateRange(at('2000-01-01T00:00:00Z'), { from: '', to: '' })).toBe(true);
    expect(withinDateRange(at('2026-12-01T00:00:00Z'), { from: '2026-12-02', to: '' })).toBe(false);
  });
});
