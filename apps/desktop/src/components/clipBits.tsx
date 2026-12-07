import {
  AlertTriangle,
  Check,
  Cloud,
  CloudOff,
  CloudUpload,
  Hand,
  Hourglass,
  Pause,
  ShieldAlert,
  UserX,
} from 'lucide-react';
import type { ClipMetadata, HighlightKind, UploadStatus } from '../lib/contracts';
import { kindLabel, kindTone, scoreTier, uploadLabel } from '../lib/format';
import type { UploadIssue } from '../lib/uploadIssue';
import { Crown } from './brand/Crown';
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

/**
 * Highlight score badge. Elite scores (top clips) carry the crown motif. This is a clip score,
 * never a CSL ladder tier (TierBadge is for those).
 */
export function ScoreBadge({ score, size = 'md' }: { score: number; size?: 'sm' | 'md' | 'lg' }) {
  const tier = scoreTier(score);
  const top = tier === 'elite';
  return (
    <span
      className={cx('score', `score--${tier}`, `score--${size}`)}
      role="img"
      aria-label={`Highlight score ${Math.round(score)} of 100${top ? ', top clip' : ''}`}
      title={top ? 'Top clip' : undefined}
    >
      {top && size !== 'sm' && <Crown className="score__crown" size={size === 'lg' ? 16 : 11} />}
      <span className="score__value tabular">{Math.round(score)}</span>
    </span>
  );
}

/**
 * Upload state badge. With an {@link UploadIssue} it names the reason: a capacity wait shows as
 * waiting (hourglass), not as a failure; a quarantine gets the shield in the danger colour.
 */
export function UploadIndicator({
  status,
  issue,
  compact,
}: {
  status: UploadStatus;
  issue?: UploadIssue | null;
  compact?: boolean;
}) {
  const label = issue?.label ?? uploadLabel(status);
  const icon = (() => {
    if (issue?.waiting) return <Hourglass size={13} aria-hidden />;
    if (issue?.kind === 'quarantined') return <ShieldAlert size={13} aria-hidden />;
    if (issue?.kind === 'other_account') return <UserX size={13} aria-hidden />;
    switch (status.type) {
      case 'uploaded':
        return <Check size={13} aria-hidden />;
      case 'uploading':
        // P-H8: static icon; the percentage and progress bar show the activity.
        return <CloudUpload size={13} aria-hidden />;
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
    status.type === 'uploading' && status.bytes_total > 0 && !issue?.waiting
      ? Math.round((status.bytes_sent / status.bytes_total) * 100)
      : null;
  const title = issue
    ? `${label}: ${issue.message}`
    : status.type === 'failed'
      ? `${label}: ${status.error}`
      : label;
  return (
    <span
      className={cx(
        'upload-ind',
        `upload-ind--${status.type}`,
        issue?.waiting && 'upload-ind--waiting',
        issue && !issue.waiting && `upload-ind--${issue.tone}`,
        compact && 'upload-ind--compact',
      )}
      title={title}
    >
      {icon}
      <span className={compact ? 'visually-hidden' : undefined}>
        {pct !== null ? `${pct}%` : label}
      </span>
    </span>
  );
}

/** Reason-specific note under an upload row (F-35/F-41), with the raw reason in "Details". */
export function UploadNote({ issue, className }: { issue: UploadIssue; className?: string }) {
  return (
    <div className={cx('upload-note', `upload-note--${issue.tone}`, className)}>
      <p className="upload-note__msg">{issue.message}</p>
      {issue.details && (
        <details className="upload-note__details">
          <summary>Details</summary>
          <code className="upload-note__raw">{issue.details}</code>
        </details>
      )}
    </div>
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
