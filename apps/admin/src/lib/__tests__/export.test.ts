import { describe, expect, it } from 'vitest';
import type { AdminClipItem, Collection } from '../../api/contracts';
import itemJson from '../../api/__fixtures__/admin/admin_clip_item.json';
import { attachLinks, buildRows, csvCell, toCsv, toJson } from '../export';
import { fillDays, niceScale } from '../../features/storage/charts';
import { formatBytes, formatDuration } from '../format';

const item = itemJson as AdminClipItem;

describe('collection export', () => {
  it('builds rows in collection order with 1-based positions', () => {
    const rows = buildRows([item, { ...item, owner_display_name: 'B' }]);
    expect(rows.map((r) => r.position)).toEqual([1, 2]);
    expect(rows[0]).toMatchObject({
      clip_id: item.clip.id,
      steam_id: '76561198000000002',
      score: 95,
      review_status: 'pending',
      teams: 'Alpha vs Bravo',
    });
  });

  it('escapes CSV and neutralises spreadsheet formulas', () => {
    expect(csvCell('a,b')).toBe('"a,b"');
    expect(csvCell('say "hi"')).toBe('"say ""hi"""');
    expect(csvCell('=HYPERLINK("http://evil")')).toBe(`"'=HYPERLINK(""http://evil"")"`);
    expect(csvCell('+1')).toBe("'+1");
    expect(csvCell('@SUM(A1)')).toBe("'@SUM(A1)");
    expect(csvCell(-5)).toBe('-5'); // numbers are data, not formulas
    expect(csvCell(null)).toBe('');
  });

  it('CSV has a header, CRLF rows and only adds link columns when links were fetched', () => {
    const rows = buildRows([item]);
    const plain = toCsv(rows).split('\r\n');
    expect(plain[0]).toBe(
      'position,clip_id,title,player,steam_id,score,review_status,tournament,teams,round',
    );
    expect(plain).toHaveLength(3);
    const withLinks = toCsv([
      { ...rows[0]!, download_url: 'https://x/y?a=1&b=2', link_expires_at: 't' },
    ]);
    expect(withLinks.split('\r\n')[0]).toMatch(/,download_url,link_expires_at$/);
  });

  it('JSON export carries the collection and clip ids', () => {
    const col: Collection = {
      id: 'c',
      name: 'Recap',
      description: null,
      created_by: null,
      created_at: 1,
      item_count: 1,
    };
    const parsed = JSON.parse(toJson(col, buildRows([item]))) as {
      collection: { name: string };
      clips: { clip_id: string }[];
    };
    expect(parsed.collection.name).toBe('Recap');
    expect(parsed.clips[0]?.clip_id).toBe(item.clip.id);
  });

  it('fetches links with bounded concurrency and reports progress', async () => {
    const rows = buildRows(Array.from({ length: 9 }, () => item)).map((r, i) => ({
      ...r,
      clip_id: `id${i}`,
    }));
    let active = 0;
    let peak = 0;
    const progress: number[] = [];
    const out = await attachLinks(
      rows,
      async (id) => {
        active += 1;
        peak = Math.max(peak, active);
        await new Promise((r) => setTimeout(r, 5));
        active -= 1;
        return { url: `https://dl/${id}`, expires_at: 1_800_000_000_000 };
      },
      { concurrency: 3, onProgress: (d) => progress.push(d) },
    );
    expect(peak).toBeLessThanOrEqual(3);
    expect(out.map((r) => r.download_url)).toEqual(rows.map((r) => `https://dl/${r.clip_id}`));
    expect(progress.at(-1)).toBe(9);
  });
});

describe('storage chart helpers', () => {
  it('fills missing days so the axis is continuous', () => {
    const out = fillDays([
      { day: '2026-12-01', clips: 2, bytes: 10 },
      { day: '2026-12-04', clips: 1, bytes: 5 },
    ]);
    expect(out.map((d) => d.day)).toEqual(['2026-12-01', '2026-12-02', '2026-12-03', '2026-12-04']);
    expect(out[1]).toEqual({ day: '2026-12-02', clips: 0, bytes: 0 });
    expect(fillDays([])).toEqual([]);
  });

  it('limits the window to the last 30 days', () => {
    const out = fillDays([
      { day: '2026-10-01', clips: 1, bytes: 1 },
      { day: '2026-12-06', clips: 1, bytes: 1 },
    ]);
    expect(out).toHaveLength(30);
    expect(out.at(-1)?.day).toBe('2026-12-06');
  });

  it('chooses round binary-unit ticks', () => {
    const MiB = 1024 ** 2;
    const s = niceScale(562 * MiB);
    expect(s.step).toBe(200 * MiB);
    expect(s.max).toBe(600 * MiB);
    expect(niceScale(0)).toEqual({ max: 1, step: 1 });
    expect(niceScale(900).max).toBeGreaterThanOrEqual(900);
  });
});

describe('formatting', () => {
  it('bytes and durations', () => {
    expect(formatBytes(512)).toBe('512 B');
    expect(formatBytes(13_631_488)).toBe('13.0 MiB');
    expect(formatBytes(2.5 * 1024 ** 3)).toBe('2.5 GiB');
    expect(formatDuration(14_250)).toBe('0:14');
    expect(formatDuration(75_000)).toBe('1:15');
  });
});
