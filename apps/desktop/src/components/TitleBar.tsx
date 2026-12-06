import { getTransport } from '../lib/api';
import { formatDuration, recorderStateLabel } from '../lib/format';
import { pauseMotionForHide } from '../lib/motion';
import { statusStore } from '../state/app';
import { useStore } from '../state/store';
import { Wordmark } from './Logo';
import { StatusDot, cx, type Tone } from './ui';

function WinIcon({ kind }: { kind: 'min' | 'max' | 'close' }) {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden>
      {kind === 'min' && <path d="M0 5.5h10" stroke="currentColor" />}
      {kind === 'max' && (
        <rect x="0.5" y="0.5" width="9" height="9" fill="none" stroke="currentColor" />
      )}
      {kind === 'close' && <path d="M0.5 0.5l9 9M9.5 0.5l-9 9" stroke="currentColor" />}
    </svg>
  );
}

function RecorderPill() {
  const status = useStore(statusStore);
  if (!status) return null;
  const { recorder, recorder_connected } = status;
  const state = recorder_connected ? recorder.state : 'offline';
  const tone: Tone =
    state === 'buffering'
      ? 'danger'
      : state === 'waiting_for_target'
        ? 'warn'
        : state === 'error'
          ? 'danger'
          : 'neutral';
  return (
    <div className={cx('rec-pill', `rec-pill--${state}`)} role="status" aria-live="polite">
      <StatusDot tone={tone} pulse={state === 'buffering'} />
      <span className="rec-pill__label">
        {state === 'buffering' ? 'REC' : recorderStateLabel(recorder.state, recorder_connected)}
      </span>
      {state === 'buffering' && (
        <span className="rec-pill__meta tabular">
          {formatDuration(recorder.buffered_ms)} buffered
        </span>
      )}
    </div>
  );
}

export function TitleBar() {
  const transport = getTransport();
  const win = transport.window;
  return (
    <header className="titlebar" data-tauri-drag-region>
      <div className="titlebar__brand" data-tauri-drag-region>
        <Wordmark />
        {import.meta.env.DEV && transport.kind === 'fixtures' && (
          <span
            className="dev-badge"
            title="Browser-only development data. Never shipped in production builds."
          >
            DEV FIXTURES
          </span>
        )}
      </div>
      <div className="titlebar__center" data-tauri-drag-region>
        <RecorderPill />
      </div>
      <div className="titlebar__controls">
        <button
          type="button"
          className="winctl"
          aria-label="Minimize"
          onClick={() => {
            pauseMotionForHide();
            void win.minimize();
          }}
        >
          <WinIcon kind="min" />
        </button>
        <button
          type="button"
          className="winctl"
          aria-label="Maximize or restore"
          onClick={() => void win.toggleMaximize()}
        >
          <WinIcon kind="max" />
        </button>
        <button
          type="button"
          className="winctl winctl--close"
          aria-label="Close to tray"
          title="Close to tray — CSL Capture keeps running"
          onClick={() => {
            pauseMotionForHide();
            void win.hide();
          }}
        >
          <WinIcon kind="close" />
        </button>
      </div>
    </header>
  );
}
