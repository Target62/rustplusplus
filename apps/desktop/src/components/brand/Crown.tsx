/**
 * The crown motif (brief §3): an original, simple outlined crown drawn for CSL Capture. It marks
 * "best", "top clip" and "MVP" and sits above the CSL wordmark. Gold (`--crown`) by default.
 * Decorative unless `label` is given, in which case it is exposed as an image with that name.
 */
export function Crown({
  size = 14,
  label,
  className,
}: {
  size?: number;
  label?: string;
  className?: string;
}) {
  const a11y = label ? { role: 'img', 'aria-label': label } : { 'aria-hidden': true };
  return (
    <svg
      className={`crown${className ? ` ${className}` : ''}`}
      width={size}
      height={Math.round(size * 0.8)}
      viewBox="0 0 20 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinejoin="round"
      strokeLinecap="round"
      {...a11y}
    >
      {label ? <title>{label}</title> : null}
      {/* band + three points, with small jewels on the tips */}
      <path d="M3 13.5h14M3.4 11 2 4.2l4.6 3.3L10 2l3.4 5.5L18 4.2 16.6 11Z" />
      <circle cx="2" cy="3.4" r="0.9" fill="currentColor" stroke="none" />
      <circle cx="10" cy="1.2" r="0.9" fill="currentColor" stroke="none" />
      <circle cx="18" cy="3.4" r="0.9" fill="currentColor" stroke="none" />
    </svg>
  );
}

/** "Top clip" marker for featured clips. Never used for ladder tiers (see TierBadge). */
export function TopClipMark({ className }: { className?: string }) {
  return (
    <span className={`top-clip${className ? ` ${className}` : ''}`} title="Top clip">
      <Crown size={14} label="Top clip" />
    </span>
  );
}
