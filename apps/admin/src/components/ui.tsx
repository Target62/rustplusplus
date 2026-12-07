import { useState, type ButtonHTMLAttributes, type ReactNode } from 'react';
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Copy,
  Loader2,
  ShieldAlert,
  ShieldCheck,
  XCircle,
  Wrench,
  Clock,
  Mic,
} from 'lucide-react';
import type { HighlightKind, ReviewStatus, Sha256Verification } from '../api/contracts';
import { describeError } from '../api/errors';
import { KIND_TAG_LABEL, STATUS_LABEL, kindLabel, scoreTier } from '../lib/format';
import { OPERATOR_ART, brandAsset } from './brand/assets';

type Variant = 'default' | 'primary' | 'danger' | 'ghost' | 'success' | 'warn';

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
  loading?: boolean;
  icon?: ReactNode;
  kbd?: string;
  size?: 'sm' | 'md';
}

export function Button({
  variant = 'default',
  loading,
  icon,
  kbd,
  size = 'md',
  children,
  className,
  disabled,
  type = 'button',
  ...rest
}: ButtonProps) {
  return (
    <button
      type={type}
      className={`btn btn-${variant} btn-${size}${className ? ` ${className}` : ''}`}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
      {...rest}
    >
      {loading ? <Loader2 className="spin" size={14} aria-hidden /> : icon}
      {children}
      {kbd ? (
        <kbd className="btn-kbd" aria-hidden>
          {kbd}
        </kbd>
      ) : null}
    </button>
  );
}

export function Spinner({ label = 'Loading' }: { label?: string }) {
  return (
    <span className="spinner" role="status">
      <Loader2 className="spin" size={16} aria-hidden />
      <span className="sr-only">{label}</span>
    </span>
  );
}

export function LoadingBlock({ label = 'Loading…' }: { label?: string }) {
  return (
    <div className="state-block" role="status" aria-live="polite">
      <Loader2 className="spin" size={22} aria-hidden />
      <p>{label}</p>
    </div>
  );
}

/** CSL operator art for empty states (brief §4), lazy-loaded over a static ember glow. */
export function OperatorArt() {
  return (
    <span className="state-art" aria-hidden="true">
      <img
        src={brandAsset(OPERATOR_ART)}
        alt=""
        width={1024}
        height={768}
        loading="lazy"
        decoding="async"
      />
    </span>
  );
}

/**
 * Empty state. Shows the CSL operator art unless a specific `icon` is given; `compact` for
 * narrow panels.
 */
export function EmptyState({
  title,
  hint,
  action,
  icon,
  compact,
}: {
  title: string;
  hint?: string;
  action?: ReactNode;
  icon?: ReactNode;
  compact?: boolean;
}) {
  return (
    <div className={`state-block${compact ? ' state-block-compact' : ''}`}>
      {icon ? <span className="state-icon">{icon}</span> : <OperatorArt />}
      <h3>{title}</h3>
      {hint ? <p>{hint}</p> : null}
      {action}
    </div>
  );
}

export function ErrorState({
  error,
  onRetry,
  title = 'Something went wrong',
}: {
  error: unknown;
  onRetry?: () => void;
  title?: string;
}) {
  return (
    <div className="state-block state-error" role="alert">
      <span className="state-icon">
        <AlertTriangle size={26} aria-hidden />
      </span>
      <h3>{title}</h3>
      <p>{describeError(error)}</p>
      {onRetry ? <Button onClick={onRetry}>Try again</Button> : null}
    </div>
  );
}

export function ScoreBadge({ score }: { score: number | null | undefined }) {
  if (score === null || score === undefined) {
    return (
      <span className="score score-none" title="No highlight score (manual clip)">
        —
      </span>
    );
  }
  return (
    <span
      className={`score score-${scoreTier(score)}`}
      title={`Highlight score ${score.toFixed(1)}`}
    >
      {Math.round(score)}
    </span>
  );
}

export function KindChip({ kind }: { kind: HighlightKind }) {
  return <span className={`chip chip-${kind.type}`}>{kindLabel(kind)}</span>;
}

export function KindTagLabel({ tag }: { tag: HighlightKind['type'] }) {
  return <>{KIND_TAG_LABEL[tag]}</>;
}

const STATUS_ICON: Record<ReviewStatus, ReactNode> = {
  pending: <Clock size={12} aria-hidden />,
  approved: <CheckCircle2 size={12} aria-hidden />,
  rejected: <XCircle size={12} aria-hidden />,
  needs_edit: <Wrench size={12} aria-hidden />,
};

export function StatusBadge({ status }: { status: ReviewStatus | null | undefined }) {
  if (!status) return <span className="status status-unknown">Unknown</span>;
  return (
    <span className={`status status-${status}`}>
      {STATUS_ICON[status]}
      {STATUS_LABEL[status]}
    </span>
  );
}

export function VerifiedBadge({ verified }: { verified: boolean }) {
  return verified ? (
    <span className="verified" title="Highlight confirmed against signed server telemetry">
      <ShieldCheck size={13} aria-hidden /> Verified
    </span>
  ) : (
    <span className="unverified" title="Not confirmed against server telemetry">
      Unverified
    </span>
  );
}

const INTEGRITY_TITLE: Record<Sha256Verification, string> = {
  verified: 'Content hash verified: the stored file matches the SHA-256 the app declared',
  pending: 'Content hash not checked yet: the SHA-256 is only what the app declared',
  error: 'Content hash check failed (storage error): the clip stays available but unverified',
  unknown: 'Unknown content-hash state from a newer backend: treat as unverified',
  mismatch: 'Quarantined: the uploaded file did not match its SHA-256; it was deleted',
};

/**
 * Server-side content check of the uploaded file (T2.9, F-40). Not the same as
 * {@link VerifiedBadge} (telemetry, a shield): this one uses a check mark. Absent on older
 * backends = pending. `compact` (queue table) leaves out why a clip is unverified.
 */
export function IntegrityBadge({
  state,
  compact = false,
}: {
  state: Sha256Verification | null | undefined;
  compact?: boolean;
}) {
  const s = state ?? 'pending';
  const title = INTEGRITY_TITLE[s];
  if (s === 'verified') {
    return (
      <span className="integrity integrity-verified" title={title}>
        <Check size={13} aria-hidden />
        Hash verified
      </span>
    );
  }
  if (s === 'mismatch') {
    return (
      <span className="integrity integrity-quarantined" title={title}>
        <ShieldAlert size={13} aria-hidden />
        Quarantined
      </span>
    );
  }
  return (
    <span className="integrity integrity-unverified" title={title}>
      {compact
        ? 'Hash unverified'
        : `Hash unverified (${s === 'pending' ? 'check pending' : s === 'error' ? 'check failed' : 'unknown state'})`}
    </span>
  );
}

/** SEC-201: flags audio that may carry voice chat or the player's microphone. */
export function VoiceBadge() {
  return (
    <span
      className="voice-badge"
      title="This track may contain player voice chat or microphone audio. Review before sharing."
    >
      <Mic size={12} aria-hidden /> May contain voice/mic
    </span>
  );
}

/**
 * SEC-305: the server's read of the file found voice audio the app did not declare. Calm but
 * explicit; the icon and the words carry the meaning, not the colour.
 */
export function AudioUnderstatedBadge({ compact = false }: { compact?: boolean }) {
  return (
    <span
      className="voice-badge audio-understated"
      title="The server read this file's audio tracks and found voice or mic audio the app did not declare. Review before sharing."
    >
      <ShieldAlert size={12} aria-hidden />
      {compact ? 'Undeclared voice' : "File has voice audio the app didn't declare"}
    </span>
  );
}

/** R-02: the file's track labels could not be read while the app declared the clip clean. */
export function LabelsUnreadableBadge() {
  return (
    <span
      className="voice-badge audio-understated"
      title="The server could not read this file's track labels, and the app declared no voice audio. Worth a second look."
    >
      <ShieldAlert size={12} aria-hidden />
      Labels unreadable
    </span>
  );
}

export function CopyButton({
  value,
  label = 'Copy',
  size = 'sm',
}: {
  value: string;
  label?: string;
  size?: 'sm' | 'md';
}) {
  const [done, setDone] = useState(false);
  return (
    <Button
      size={size}
      icon={done ? <Check size={14} aria-hidden /> : <Copy size={14} aria-hidden />}
      onClick={() => {
        void navigator.clipboard.writeText(value).then(() => {
          setDone(true);
          setTimeout(() => {
            setDone(false);
          }, 2000);
        });
      }}
      aria-live="polite"
    >
      {done ? 'Copied' : label}
    </Button>
  );
}

export function PageHeader({
  title,
  subtitle,
  actions,
}: {
  title: string;
  subtitle?: ReactNode;
  actions?: ReactNode;
}) {
  return (
    <header className="page-header">
      <div>
        <h1>{title}</h1>
        {subtitle ? <p className="page-sub">{subtitle}</p> : null}
      </div>
      {actions ? <div className="page-actions">{actions}</div> : null}
    </header>
  );
}

export function SkeletonRows({ rows = 8, cols = 6 }: { rows?: number; cols?: number }) {
  return (
    <div className="skeleton" role="status" aria-label="Loading">
      {Array.from({ length: rows }, (_, r) => (
        <div className="skeleton-row" key={r}>
          {Array.from({ length: cols }, (_, c) => (
            <span key={c} style={{ width: `${40 + ((r * 7 + c * 13) % 45)}%` }} />
          ))}
        </div>
      ))}
    </div>
  );
}
