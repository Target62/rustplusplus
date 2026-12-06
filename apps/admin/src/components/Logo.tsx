/**
 * CSL Capture mark + wordmark: the same original artwork as apps/desktop (copied, not imported;
 * see apps/desktop/DESIGN.md "Brand"). A volt badge with the 45 degree "CSL notch" holding a
 * capture "C" and a record dot.
 */
export function Mark({ size = 24, mono = false }: { size?: number; mono?: boolean }) {
  return (
    <svg width={size} height={size} viewBox="0 0 64 64" aria-hidden className="mark">
      <path
        fill={mono ? 'currentColor' : 'var(--volt)'}
        d="M12 4h35l13 13v35a8 8 0 0 1-8 8H12a8 8 0 0 1-8-8V12a8 8 0 0 1 8-8Z"
      />
      <path fill="none" stroke="var(--bg-0)" strokeWidth="7" d="M42.7 23A14 14 0 1 0 42.7 41" />
      <circle cx="32" cy="32" r="4.5" fill="var(--bg-0)" />
    </svg>
  );
}

export function Wordmark({ large }: { large?: boolean }) {
  return (
    <span className={`wordmark${large ? ' wordmark-lg' : ''}`} role="img" aria-label="CSL Capture">
      <Mark size={large ? 36 : 24} />
      <span className="wordmark__csl" aria-hidden>
        CSL
      </span>
      <span className="wordmark__capture" aria-hidden>
        Capture
      </span>
    </span>
  );
}
