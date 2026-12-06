import type { AdminClipItem, Collection } from '../api/contracts';

export interface ExportRow {
  position: number;
  clip_id: string;
  title: string;
  player: string;
  steam_id: string;
  score: number | null;
  review_status: string;
  tournament: string;
  teams: string;
  round: number | null;
  download_url?: string;
  link_expires_at?: string;
}

export function buildRows(items: AdminClipItem[]): ExportRow[] {
  return items.map((i, idx) => ({
    position: idx + 1,
    clip_id: i.clip.id,
    title: i.clip.highlight?.title || i.clip.title,
    player: i.owner_display_name,
    steam_id: i.owner_steam_id,
    score: i.clip.highlight?.score ?? null,
    review_status: i.review_status,
    tournament: i.tournament_name ?? i.clip.match_context?.tournament_name ?? '',
    teams: (i.clip.match_context?.teams ?? []).join(' vs '),
    round: i.clip.match_context?.round ?? i.clip.highlight?.round ?? null,
  }));
}

/** Neutralise spreadsheet formula injection (`=`, `+`, `-`, `@`, tab, CR) and quote per RFC 4180. */
export function csvCell(v: string | number | null | undefined): string {
  if (v === null || v === undefined) return '';
  let s = String(v);
  if (/^[=+\-@\t\r]/.test(s) && typeof v === 'string') s = `'${s}`;
  return /[",\n\r]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
}

export function toCsv(rows: ExportRow[]): string {
  const withLinks = rows.some((r) => r.download_url);
  const header: (keyof ExportRow)[] = [
    'position',
    'clip_id',
    'title',
    'player',
    'steam_id',
    'score',
    'review_status',
    'tournament',
    'teams',
    'round',
    ...(withLinks ? (['download_url', 'link_expires_at'] as const) : []),
  ];
  const lines = [header.join(',')];
  for (const r of rows) lines.push(header.map((h) => csvCell(r[h])).join(','));
  return `${lines.join('\r\n')}\r\n`;
}

export function toJson(collection: Collection, rows: ExportRow[]): string {
  return JSON.stringify(
    {
      collection: {
        id: collection.id,
        name: collection.name,
        description: collection.description ?? null,
      },
      exported_at: new Date().toISOString(),
      clips: rows,
    },
    null,
    2,
  );
}

/** Resolves presigned links with bounded concurrency; links expire (~10 min), so only on demand. */
export async function attachLinks(
  rows: ExportRow[],
  fetchLink: (clipId: string) => Promise<{ url: string; expires_at: number }>,
  opts: {
    concurrency?: number;
    onProgress?: (done: number, total: number) => void;
    signal?: AbortSignal;
  } = {},
): Promise<ExportRow[]> {
  const out = rows.map((r) => ({ ...r }));
  let next = 0;
  let done = 0;
  const worker = async () => {
    for (;;) {
      if (opts.signal?.aborted) return;
      const i = next++;
      const row = out[i];
      if (!row) return;
      const d = await fetchLink(row.clip_id);
      row.download_url = d.url;
      row.link_expires_at = new Date(d.expires_at).toISOString();
      done += 1;
      opts.onProgress?.(done, out.length);
    }
  };
  await Promise.all(Array.from({ length: Math.min(opts.concurrency ?? 4, out.length) }, worker));
  return out;
}

export function saveFile(name: string, mime: string, content: string): void {
  const url = URL.createObjectURL(new Blob([content], { type: `${mime};charset=utf-8` }));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => {
    URL.revokeObjectURL(url);
  }, 1000);
}

export function slug(s: string): string {
  return (
    s
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, '-')
      .replace(/^-|-$/g, '') || 'collection'
  );
}
