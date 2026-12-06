import { AlertTriangle, CheckCircle2, Info, Play, X, XOctagon } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import type { NoticeLevel } from '../lib/contracts';
import { formatDuration } from '../lib/format';
import { useThumbnail } from '../lib/thumbnails';
import { navigate } from '../router';
import { dismissToast, toastStore, type Toast } from '../state/app';
import { useStore } from '../state/store';
import { Button, IconButton, cx } from './ui';

const ICONS: Record<NoticeLevel, typeof Info> = {
  info: Info,
  success: CheckCircle2,
  warning: AlertTriangle,
  error: XOctagon,
};

export const TOAST_MS: Record<NoticeLevel, number> = {
  info: 5000,
  success: 6000,
  warning: 8000,
  error: 10000,
};

function ToastItem({ toast }: { toast: Toast }) {
  const [paused, setPaused] = useState(false);
  const remaining = useRef(TOAST_MS[toast.level]);
  const thumb = useThumbnail(toast.clip ?? null);

  useEffect(() => {
    if (paused) return;
    const started = Date.now();
    const timer = setTimeout(() => dismissToast(toast.id), remaining.current);
    return () => {
      clearTimeout(timer);
      remaining.current -= Date.now() - started;
    };
  }, [paused, toast.id]);

  const Icon = ICONS[toast.level];
  const clip = toast.clip;
  return (
    <li
      className={cx('toast', `toast--${toast.level}`, clip && 'toast--clip')}
      onMouseEnter={() => setPaused(true)}
      onMouseLeave={() => setPaused(false)}
      onFocus={() => setPaused(true)}
      onBlur={() => setPaused(false)}
    >
      {clip ? (
        <div className="toast__thumb" aria-hidden>
          {thumb ? <img src={thumb} alt="" /> : <span className="toast__thumb-fallback" />}
          <span className="toast__thumb-dur tabular">{formatDuration(clip.duration_ms)}</span>
        </div>
      ) : (
        <Icon className="toast__icon" size={18} aria-hidden />
      )}
      <div className="toast__text">
        <p className="toast__title">{toast.title}</p>
        {toast.body && <p className="toast__body">{toast.body}</p>}
        {clip && (
          <div className="toast__actions">
            <Button
              size="sm"
              variant="primary"
              icon={Play}
              onClick={() => {
                dismissToast(toast.id);
                navigate(`/clips/${clip.id}`);
              }}
            >
              View
            </Button>
          </div>
        )}
      </div>
      <IconButton
        icon={X}
        label="Dismiss notification"
        size="sm"
        onClick={() => dismissToast(toast.id)}
      />
      {!paused && (
        <span
          className="toast__timer"
          style={{ animationDuration: `${TOAST_MS[toast.level]}ms` }}
          aria-hidden
        />
      )}
    </li>
  );
}

export function Toaster() {
  const toasts = useStore(toastStore);
  return (
    <section className="toaster" aria-label="Notifications">
      <ol className="toaster__list" aria-live="polite" aria-relevant="additions">
        {toasts.map((t) => (
          <ToastItem key={t.id} toast={t} />
        ))}
      </ol>
    </section>
  );
}
