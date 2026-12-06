import { AlertTriangle, Check, Cloud, CloudOff, Hand, Loader, Pause } from 'lucide-react';
import type { ClipMetadata, HighlightKind, UploadStatus } from '../lib/contracts';
import { kindLabel, kindTone, scoreTier, uploadLabel } from '../lib/format';
import { cx } from './ui';

export function KindChip({ kind }: { kind: HighlightKind }) {
  return <span className={cx('kind-chip', `kind-chip--${kindTone(kind)}`)}>{kindLabel(kind)}</span>;
}

export function KindChips({ kinds, max = 3 }: { kinds: HighlightKind[]; max?: number }) {
  const shown = kinds.slice(0, max);
  const rest = kinds.length - shown.length;
  return (
    <span className="kind-chips">
      {shown.map((k, i) => (
        <KindChip key={`${k.type}-${i}`} kind={k} />
      ))}
      {rest > 0 && <span className="kind-chip kind-chip--more">+{rest}</span>}
    </span>
  );
}

/** Angular score badge (the CSL notch motif). */
export function ScoreBadge({ score, size = 'md' }: { score: number; size?: 'sm' | 'md' | 'lg' }) {
  return (
    <span
      className={cx('score', `score--${scoreTier(score)}`, `score--${size}`)}
      aria-label={`Highlight score ${Math.round(score)} of 100`}
    >
      <span className="score__value tabular">{Math.round(score)}</span>
    </span>
  );
}

export function UploadIndicator({ status, compact }: { status: UploadStatus; compact?: boolean }) {
  const label = uploadLabel(status);
  const icon = (() => {
    switch (status.type) {
      case 'uploaded':
        return <Check size={13} aria-hidden />;
      case 'uploading':
        return <Loader size={13} aria-hidden className="spin" />;
      case 'queued':
        return <Cloud size={13} aria-hidden />;
      case 'paused':
        return <Pause size={13} aria-hidden />;
      case 'failed':
        return <AlertTriangle size={13} aria-hidden />;
      case 'not_uploaded':
        return <CloudOff size={13} aria-hidden />;
    }
  })();
  const pct =
    status.type === 'uploading' && status.bytes_total > 0
      ? Math.round((status.bytes_sent / status.bytes_total) * 100)
      : null;
  return (
    <span
      className={cx('upload-ind', `upload-ind--${status.type}`, compact && 'upload-ind--compact')}
      title={status.type === 'failed' ? `${label}: ${status.error}` : label}
    >
      {icon}
      <span className={compact ? 'visually-hidden' : undefined}>
        {pct !== null ? `${pct}%` : label}
      </span>
    </span>
  );
}

export function ManualBadge() {
  return (
    <span className="kind-chip kind-chip--manual">
      <Hand size={11} aria-hidden /> Manual
    </span>
  );
}

export function clipKinds(clip: ClipMetadata): HighlightKind[] {
  return clip.highlight?.kinds ?? [];
}
