import { Crown } from './brand/Crown';

/**
 * CSL Capture mark + wordmark (CSL / 8v8.gg brand, docs/brand/CSL-BRAND.md). Original artwork,
 * shared with apps/admin: a CSL-red hard-edged badge holding a capture "C" and a record dot; the
 * crown motif sits above the "CSL" wordmark. Same artwork as `src/assets/brand/mark.svg`. The app
 * and tray icons use `app-icon.svg` (the badge under a crown on a black tile).
 */
export function Mark({ size = 24, mono = false }: { size?: number; mono?: boolean }) {
  return (
    <svg width={size} height={size} viewBox="0 0 64 64" aria-hidden className="mark">
      <rect
        x="4"
        y="4"
        width="56"
        height="56"
        rx="8"
        fill={mono ? 'currentColor' : 'var(--accent)'}
      />
      <path
        fill="none"
        stroke={mono ? 'var(--bg-0)' : 'var(--accent-ink)'}
        strokeWidth="7"
        d="M42.7 23A14 14 0 1 0 42.7 41"
      />
      <circle cx="32" cy="32" r="4.5" fill={mono ? 'var(--bg-0)' : 'var(--accent-ink)'} />
    </svg>
  );
}

export function Wordmark({ large = false }: { large?: boolean }) {
  return (
    <span
      className={large ? 'wordmark wordmark--lg' : 'wordmark'}
      role="img"
      aria-label="CSL Capture"
    >
      <Mark size={large ? 34 : 20} />
      <span className="wordmark__csl" aria-hidden>
        <Crown className="wordmark__crown" size={large ? 22 : 13} />
        CSL
      </span>
      <span className="wordmark__capture" aria-hidden>
        Capture
      </span>
    </span>
  );
}
