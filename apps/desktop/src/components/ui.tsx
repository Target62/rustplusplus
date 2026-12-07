import {
  forwardRef,
  useId,
  type ButtonHTMLAttributes,
  type InputHTMLAttributes,
  type ReactNode,
  type SelectHTMLAttributes,
} from 'react';
import type { LucideIcon } from 'lucide-react';
import { OperatorArt } from './brand/OperatorArt';

const cx = (...c: (string | false | null | undefined)[]) => c.filter(Boolean).join(' ');
export { cx };

// ---------------------------------------------------------------- buttons

type Variant = 'primary' | 'secondary' | 'ghost' | 'danger';
type Size = 'sm' | 'md' | 'lg';

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
  size?: Size;
  icon?: LucideIcon;
  busy?: boolean;
  /** Keyboard hint rendered after the label, e.g. "Alt+F10". */
  kbd?: string;
}

export const Button = forwardRef<HTMLButtonElement, ButtonProps>(function Button(
  {
    variant = 'secondary',
    size = 'md',
    icon: Icon,
    busy,
    kbd,
    className,
    children,
    disabled,
    ...rest
  },
  ref,
) {
  return (
    <button
      ref={ref}
      type="button"
      className={cx('btn', `btn--${variant}`, `btn--${size}`, busy && 'is-busy', className)}
      disabled={disabled || busy}
      aria-busy={busy || undefined}
      {...rest}
    >
      {busy ? <Spinner /> : Icon ? <Icon className="btn__icon" aria-hidden size={16} /> : null}
      {children !== undefined && <span className="btn__label">{children}</span>}
      {kbd && <Kbd>{kbd}</Kbd>}
    </button>
  );
});

export interface IconButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  icon: LucideIcon;
  label: string;
  variant?: 'ghost' | 'secondary' | 'overlay';
  size?: Size;
  pressed?: boolean;
}

export const IconButton = forwardRef<HTMLButtonElement, IconButtonProps>(function IconButton(
  { icon: Icon, label, variant = 'ghost', size = 'md', pressed, className, ...rest },
  ref,
) {
  return (
    <button
      ref={ref}
      type="button"
      aria-label={label}
      title={label}
      aria-pressed={pressed}
      className={cx('icon-btn', `icon-btn--${variant}`, `icon-btn--${size}`, className)}
      {...rest}
    >
      <Icon aria-hidden size={size === 'sm' ? 15 : size === 'lg' ? 20 : 17} />
    </button>
  );
});

export function Spinner({ label }: { label?: string }) {
  return <span className="spinner" role={label ? 'status' : undefined} aria-label={label} />;
}

export function Kbd({ children }: { children: ReactNode }) {
  return <kbd className="kbd">{children}</kbd>;
}

// ---------------------------------------------------------------- form controls

export interface FieldProps {
  label: string;
  hint?: ReactNode;
  error?: string | undefined;
  children: (ids: { id: string; describedBy: string | undefined; invalid: boolean }) => ReactNode;
  inline?: boolean;
  aside?: ReactNode;
}

export function Field({ label, hint, error, children, inline, aside }: FieldProps) {
  const id = useId();
  const hintId = `${id}-hint`;
  const errId = `${id}-err`;
  const describedBy =
    [hint ? hintId : null, error ? errId : null].filter(Boolean).join(' ') || undefined;
  return (
    <div className={cx('field', inline && 'field--inline', error && 'field--invalid')}>
      <div className="field__head">
        <label className="field__label" htmlFor={id}>
          {label}
        </label>
        {aside}
      </div>
      <div className="field__control">{children({ id, describedBy, invalid: Boolean(error) })}</div>
      {hint && !error && (
        <p className="field__hint" id={hintId}>
          {hint}
        </p>
      )}
      {error && (
        <p className="field__error" id={errId} role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

export const TextInput = forwardRef<HTMLInputElement, InputHTMLAttributes<HTMLInputElement>>(
  function TextInput({ className, ...rest }, ref) {
    return <input ref={ref} className={cx('input', className)} {...rest} />;
  },
);

export interface NumberInputProps extends Omit<
  InputHTMLAttributes<HTMLInputElement>,
  'value' | 'onChange' | 'type'
> {
  value: number;
  onValue: (v: number) => void;
  suffix?: string;
}

export function NumberInput({ value, onValue, suffix, className, ...rest }: NumberInputProps) {
  return (
    <div className={cx('input-affix', className)}>
      <input
        type="number"
        className="input input--number tabular"
        value={Number.isFinite(value) ? value : ''}
        onChange={(e) => onValue(e.target.value === '' ? Number.NaN : Number(e.target.value))}
        {...rest}
      />
      {suffix && <span className="input-affix__suffix">{suffix}</span>}
    </div>
  );
}

export function Select({ className, children, ...rest }: SelectHTMLAttributes<HTMLSelectElement>) {
  return (
    <div className={cx('select', className)}>
      <select {...rest}>{children}</select>
      <svg className="select__chevron" viewBox="0 0 12 12" aria-hidden>
        <path d="M3 4.5 6 7.5 9 4.5" fill="none" stroke="currentColor" strokeWidth="1.5" />
      </svg>
    </div>
  );
}

export interface ToggleProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label: string;
  description?: ReactNode;
  disabled?: boolean;
  id?: string;
}

/** Switch with its label; the whole row is clickable. */
export function Toggle({ checked, onChange, label, description, disabled, id }: ToggleProps) {
  const autoId = useId();
  const tid = id ?? autoId;
  const descId = `${tid}-desc`;
  return (
    <div className={cx('toggle-row', disabled && 'is-disabled')}>
      <div className="toggle-row__text">
        <label htmlFor={tid} className="toggle-row__label">
          {label}
        </label>
        {description && (
          <p className="toggle-row__desc" id={descId}>
            {description}
          </p>
        )}
      </div>
      <button
        id={tid}
        type="button"
        role="switch"
        aria-checked={checked}
        aria-describedby={description ? descId : undefined}
        disabled={disabled}
        className="switch"
        onClick={() => onChange(!checked)}
      >
        <span className="switch__thumb" />
      </button>
    </div>
  );
}

export interface SliderProps {
  value: number;
  min: number;
  max: number;
  step?: number;
  onChange: (v: number) => void;
  label: string;
  format?: (v: number) => string;
  disabled?: boolean;
  id?: string;
  describedBy?: string | undefined;
}

export function Slider({
  value,
  min,
  max,
  step = 1,
  onChange,
  label,
  format,
  disabled,
  id,
  describedBy,
}: SliderProps) {
  const pct = ((value - min) / (max - min)) * 100;
  const text = format ? format(value) : String(value);
  return (
    <div className={cx('slider', disabled && 'is-disabled')}>
      <input
        id={id}
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        disabled={disabled}
        aria-label={label}
        aria-valuetext={text}
        aria-describedby={describedBy}
        onChange={(e) => onChange(Number(e.target.value))}
        style={{ '--pct': `${pct}%` } as React.CSSProperties}
      />
      <output className="slider__value tabular">{text}</output>
    </div>
  );
}

export interface SegmentedProps<T extends string> {
  value: T;
  options: readonly { value: T; label: string; icon?: LucideIcon }[];
  onChange: (v: T) => void;
  label: string;
  size?: 'sm' | 'md';
}

export function Segmented<T extends string>({
  value,
  options,
  onChange,
  label,
  size = 'md',
}: SegmentedProps<T>) {
  return (
    <div className={cx('segmented', `segmented--${size}`)} role="radiogroup" aria-label={label}>
      {options.map((o) => {
        const Icon = o.icon;
        const active = o.value === value;
        return (
          <button
            key={o.value}
            type="button"
            role="radio"
            aria-checked={active}
            tabIndex={active ? 0 : -1}
            className={cx('segmented__item', active && 'is-active')}
            onClick={() => onChange(o.value)}
            onKeyDown={(e) => {
              if (e.key !== 'ArrowRight' && e.key !== 'ArrowLeft') return;
              e.preventDefault();
              const i = options.findIndex((x) => x.value === value);
              const next =
                options[(i + (e.key === 'ArrowRight' ? 1 : -1) + options.length) % options.length];
              if (next) onChange(next.value);
              const group = e.currentTarget.parentElement;
              requestAnimationFrame(() =>
                group?.querySelector<HTMLButtonElement>('[aria-checked="true"]')?.focus(),
              );
            }}
          >
            {Icon && <Icon size={14} aria-hidden />}
            {o.label}
          </button>
        );
      })}
    </div>
  );
}

// ---------------------------------------------------------------- display

export function Card({
  className,
  children,
  as: As = 'section',
  accent,
  ...rest
}: {
  className?: string;
  children: ReactNode;
  as?: 'section' | 'div' | 'article' | 'aside';
  /** CSL-red top rail for the one hero card of a view (brand motif). */
  accent?: boolean;
  'aria-label'?: string;
  'aria-labelledby'?: string;
}) {
  return (
    <As className={cx('card', accent && 'card--accent', className)} {...rest}>
      {children}
    </As>
  );
}

export function CardHeader({
  title,
  eyebrow,
  actions,
  id,
}: {
  title: ReactNode;
  eyebrow?: ReactNode;
  actions?: ReactNode;
  id?: string;
}) {
  return (
    <header className="card__header">
      <div>
        {eyebrow && <p className="eyebrow">{eyebrow}</p>}
        <h2 className="card__title" id={id}>
          {title}
        </h2>
      </div>
      {actions && <div className="card__actions">{actions}</div>}
    </header>
  );
}

export type Tone = 'neutral' | 'accent' | 'success' | 'warn' | 'danger' | 'info';

export function Badge({
  tone = 'neutral',
  children,
  icon: Icon,
  className,
}: {
  tone?: Tone;
  children: ReactNode;
  icon?: LucideIcon;
  className?: string;
}) {
  return (
    <span className={cx('badge', `badge--${tone}`, className)}>
      {Icon && <Icon size={12} aria-hidden />}
      {children}
    </span>
  );
}

export function StatusDot({ tone, pulse, label }: { tone: Tone; pulse?: boolean; label?: string }) {
  return (
    <span
      className={cx('status-dot', `status-dot--${tone}`, pulse && 'status-dot--pulse')}
      role={label ? 'img' : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
    />
  );
}

export function EmptyState({
  icon: Icon,
  title,
  children,
  actions,
  compact,
  art,
}: {
  icon: LucideIcon;
  title: string;
  children?: ReactNode;
  actions?: ReactNode;
  compact?: boolean;
  /** Show the CSL operator art (over a static ember glow) instead of the icon. */
  art?: 'operator';
}) {
  return (
    <div className={cx('empty', compact && 'empty--compact', art && 'empty--art')}>
      {art ? (
        <OperatorArt compact={compact} />
      ) : (
        <div className="empty__icon" aria-hidden>
          <Icon size={compact ? 20 : 26} />
        </div>
      )}
      <h3 className="empty__title">{title}</h3>
      {children && <div className="empty__body">{children}</div>}
      {actions && <div className="empty__actions">{actions}</div>}
    </div>
  );
}

/** Segmented level/progress meter (`value` 0..1). */
export function SegmentMeter({
  value,
  segments = 48,
  tone = 'accent',
  label,
  valueText,
}: {
  value: number;
  segments?: number;
  tone?: 'accent' | 'live' | 'muted';
  label: string;
  valueText?: string;
}) {
  const v = Math.max(0, Math.min(1, value));
  const lit = Math.round(v * segments);
  return (
    <div
      className={cx('seg-meter', `seg-meter--${tone}`)}
      role="meter"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(v * 100)}
      aria-valuetext={valueText}
    >
      {Array.from({ length: segments }, (_, i) => (
        <span key={i} className={cx('seg-meter__seg', i < lit && 'is-lit')} />
      ))}
    </div>
  );
}

export function ProgressBar({
  value,
  label,
  tone = 'accent',
}: {
  value: number;
  label: string;
  tone?: 'accent' | 'success' | 'warn' | 'danger' | 'muted';
}) {
  const v = Math.max(0, Math.min(1, value));
  return (
    <div
      className={cx('progress', `progress--${tone}`)}
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(v * 100)}
    >
      <span className="progress__fill" style={{ width: `${v * 100}%` }} />
    </div>
  );
}

export function Stat({
  label,
  value,
  sub,
  tone,
}: {
  label: string;
  value: ReactNode;
  sub?: ReactNode;
  tone?: Tone;
}) {
  return (
    <div className={cx('stat', tone && `stat--${tone}`)}>
      <dt className="stat__label">{label}</dt>
      <dd className="stat__value tabular">{value}</dd>
      {sub && <dd className="stat__sub">{sub}</dd>}
    </div>
  );
}
