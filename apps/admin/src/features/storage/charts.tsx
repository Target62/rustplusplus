import type { StorageByDay } from '../../api/contracts';
import { formatBytes } from '../../lib/format';

/** Fill gaps so the x axis is a continuous day series (backend only returns days with uploads). */
export function fillDays(days: StorageByDay[], maxDays = 30): StorageByDay[] {
  if (days.length === 0) return [];
  const sorted = [...days].sort((a, b) => a.day.localeCompare(b.day));
  const first = sorted[0];
  const last = sorted[sorted.length - 1];
  if (!first || !last) return [];
  const byDay = new Map(sorted.map((d) => [d.day, d]));
  const out: StorageByDay[] = [];
  const end = Date.parse(`${last.day}T00:00:00Z`);
  const start = Math.max(Date.parse(`${first.day}T00:00:00Z`), end - (maxDays - 1) * 86_400_000);
  for (let t = start; t <= end; t += 86_400_000) {
    const day = new Date(t).toISOString().slice(0, 10);
    out.push(byDay.get(day) ?? { day, clips: 0, bytes: 0 });
  }
  return out;
}

/**
 * "Nice" axis maximum and tick step for a byte series. Works in binary units (KiB/MiB/GiB) so the
 * tick labels land on round numbers (e.g. 0, 200 MiB, 400 MiB, 600 MiB).
 */
export function niceScale(max: number, ticks = 4): { max: number; step: number } {
  if (max <= 0) return { max: 1, step: 1 };
  const unit = 1024 ** Math.max(0, Math.floor(Math.log(max) / Math.log(1024)));
  const raw = max / unit / ticks;
  const pow = 10 ** Math.floor(Math.log10(raw));
  const f = raw / pow;
  const stepU = (f <= 1 ? 1 : f <= 2 ? 2 : f <= 2.5 ? 2.5 : f <= 5 ? 5 : 10) * pow;
  const step = stepU * unit;
  return { max: Math.ceil(max / step) * step, step };
}

const W = 1100;
const H = 260;
const M = { top: 26, right: 12, bottom: 28, left: 64 };

export function DailyBytesChart({ days }: { days: StorageByDay[] }) {
  const series = fillDays(days);
  if (series.length === 0) return null;
  const maxBytes = Math.max(...series.map((d) => d.bytes));
  const { max, step } = niceScale(maxBytes);
  const iw = W - M.left - M.right;
  const ih = H - M.top - M.bottom;
  const slot = iw / series.length;
  const bw = Math.max(3, Math.min(26, slot * 0.68));
  const y = (v: number) => M.top + ih - (v / max) * ih;
  const ticks: number[] = [];
  for (let v = 0; v <= max + 1; v += step) ticks.push(v);
  const peak = series.reduce(
    (a, b) => (b.bytes > a.bytes ? b : a),
    series[0] ?? { day: '', clips: 0, bytes: 0 },
  );
  const total = series.reduce((a, d) => a + d.bytes, 0);
  const labelEvery = Math.ceil(series.length / 8);

  return (
    <figure className="chart">
      <svg
        viewBox={`0 0 ${W} ${H}`}
        role="img"
        aria-label={`Uploaded bytes per day over the last ${series.length} days, total ${formatBytes(total)}, peak ${formatBytes(peak.bytes)} on ${peak.day}`}
      >
        {ticks.map((t) => (
          <g key={t}>
            <line x1={M.left} x2={W - M.right} y1={y(t)} y2={y(t)} className="grid-line" />
            <text x={M.left - 8} y={y(t) + 4} textAnchor="end" className="axis-text">
              {t === 0 ? '0' : formatBytes(t)}
            </text>
          </g>
        ))}
        {series.map((d, i) => {
          const x = M.left + i * slot + (slot - bw) / 2;
          const h = Math.max(d.bytes > 0 ? 2 : 0, (d.bytes / max) * ih);
          return (
            <g key={d.day}>
              <rect x={x} y={M.top + ih - h} width={bw} height={h} rx={2} className="bar-accent">
                <title>{`${d.day}: ${d.clips} clips, ${formatBytes(d.bytes)}`}</title>
              </rect>
              {i % labelEvery === 0 || i === series.length - 1 ? (
                <text x={x + bw / 2} y={H - 9} textAnchor="middle" className="axis-text">
                  {d.day.slice(5)}
                </text>
              ) : null}
            </g>
          );
        })}
        {peak.bytes > 0
          ? (() => {
              const i = series.indexOf(peak);
              const cx = M.left + i * slot + slot / 2;
              return (
                <text
                  x={Math.min(Math.max(cx, M.left + 40), W - M.right - 40)}
                  y={Math.max(14, y(peak.bytes) - 7)}
                  textAnchor="middle"
                  className="value-label"
                >
                  {formatBytes(peak.bytes)} · {peak.clips} clip{peak.clips === 1 ? '' : 's'}
                </text>
              );
            })()
          : null}
      </svg>
      <figcaption className="sr-only">Daily upload volume</figcaption>
      <table className="sr-only">
        <caption>Uploads per day</caption>
        <thead>
          <tr>
            <th scope="col">Day (UTC)</th>
            <th scope="col">Clips</th>
            <th scope="col">Bytes</th>
          </tr>
        </thead>
        <tbody>
          {series.map((d) => (
            <tr key={d.day}>
              <td>{d.day}</td>
              <td>{d.clips}</td>
              <td>{formatBytes(d.bytes)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </figure>
  );
}

export interface BarDatum {
  key: string;
  label: string;
  value: number;
  clips: number;
  className?: string;
}

/** Horizontal bars with the value written at the bar end (direct labelling, no legend). */
export function HBarChart({ data, ariaLabel }: { data: BarDatum[]; ariaLabel: string }) {
  const max = Math.max(1, ...data.map((d) => d.value));
  return (
    <ul className="hbars" aria-label={ariaLabel}>
      {data.map((d) => (
        <li key={d.key}>
          <span className="hbar-label" title={d.label}>
            {d.label}
          </span>
          <span className="hbar-track" aria-hidden>
            <span
              className={`hbar-fill ${d.className ?? 'bar-accent-bg'}`}
              style={{ width: `${Math.max(d.value > 0 ? 1.5 : 0, (d.value / max) * 100)}%` }}
            />
          </span>
          <span className="hbar-value">
            {formatBytes(d.value)}
            <span className="muted">
              {' '}
              · {d.clips} clip{d.clips === 1 ? '' : 's'}
            </span>
          </span>
        </li>
      ))}
    </ul>
  );
}
