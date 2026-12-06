import { X } from 'lucide-react';
import { useEffect, useId, useLayoutEffect, useRef, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { LEAGUE_BACKGROUND, brandAsset } from './brand/assets';
import { IconButton, cx } from './ui';

const FOCUSABLE =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

export interface DialogProps {
  open: boolean;
  title: string;
  description?: ReactNode;
  onClose: () => void;
  children?: ReactNode;
  footer?: ReactNode;
  size?: 'sm' | 'md';
  tone?: 'default' | 'danger';
  /** Element to focus first; defaults to the first focusable control. */
  initialFocus?: React.RefObject<HTMLElement | null>;
  /** Full-screen CSL league art behind the dialog (first-run). Decorative, low fetch priority. */
  brand?: boolean;
  /** Small print on the left of the footer (e.g. the partner descriptor). */
  footerNote?: ReactNode;
}

/**
 * Modal dialog: focus is moved inside on open, trapped while open (Tab / Shift+Tab), Escape
 * closes, and focus returns to the previously focused element on close.
 */
export function Dialog({
  open,
  title,
  description,
  onClose,
  children,
  footer,
  size = 'sm',
  tone = 'default',
  initialFocus,
  brand = false,
  footerNote,
}: DialogProps) {
  const panel = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const descId = useId();
  const onCloseRef = useRef(onClose);
  useLayoutEffect(() => {
    onCloseRef.current = onClose;
  });

  useEffect(() => {
    if (!open) return;
    const previous = document.activeElement as HTMLElement | null;
    const node = panel.current;
    const first = initialFocus?.current ?? node?.querySelector<HTMLElement>(FOCUSABLE) ?? node;
    first?.focus();

    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        onCloseRef.current();
        return;
      }
      if (e.key !== 'Tab' || !node) return;
      const items = Array.from(node.querySelectorAll<HTMLElement>(FOCUSABLE));
      if (items.length === 0) return;
      const firstEl = items[0];
      const lastEl = items[items.length - 1];
      if (e.shiftKey && document.activeElement === firstEl) {
        e.preventDefault();
        lastEl?.focus();
      } else if (!e.shiftKey && document.activeElement === lastEl) {
        e.preventDefault();
        firstEl?.focus();
      }
    };
    document.addEventListener('keydown', onKey, true);
    return () => {
      document.removeEventListener('keydown', onKey, true);
      previous?.focus();
    };
  }, [open, initialFocus]);

  if (!open) return null;
  return createPortal(
    <div
      className={cx('dialog-backdrop', brand && 'dialog-backdrop--brand')}
      onMouseDown={(e) => e.target === e.currentTarget && onClose()}
    >
      {brand && (
        <img
          className="dialog-backdrop__art"
          src={brandAsset(LEAGUE_BACKGROUND)}
          alt=""
          width={1672}
          height={941}
          decoding="async"
          fetchPriority="low"
          draggable={false}
        />
      )}
      <div
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={description ? descId : undefined}
        className={cx(
          'dialog',
          `dialog--${size}`,
          tone === 'danger' && 'dialog--danger',
          brand && 'dialog--brand',
        )}
        tabIndex={-1}
      >
        <header className="dialog__header">
          <h2 id={titleId} className="dialog__title">
            {title}
          </h2>
          <IconButton icon={X} label="Close dialog" size="sm" onClick={onClose} />
        </header>
        {description && (
          <div id={descId} className="dialog__desc">
            {description}
          </div>
        )}
        {children && <div className="dialog__body">{children}</div>}
        {(footer || footerNote) && (
          <footer className="dialog__footer">
            {footerNote && <p className="dialog__note">{footerNote}</p>}
            {footer}
          </footer>
        )}
      </div>
    </div>,
    document.body,
  );
}
