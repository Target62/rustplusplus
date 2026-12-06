import { useEffect, useRef } from 'react';
import type { ReviewStatus } from '../api/contracts';

export type ShortcutAction =
  | { type: 'next' }
  | { type: 'prev' }
  | { type: 'open' }
  | { type: 'review'; status: ReviewStatus }
  | { type: 'help' }
  | { type: 'focus_search' }
  | { type: 'download' }
  | { type: 'back' };

const REVIEW_KEYS: Record<string, ReviewStatus> = {
  a: 'approved',
  r: 'rejected',
  e: 'needs_edit',
};

/** True when a text-entry control owns the keyboard (shortcuts must not fire). */
export function isTypingTarget(t: EventTarget | null): boolean {
  if (!(t instanceof HTMLElement)) return false;
  if (t.isContentEditable) return true;
  const tag = t.tagName;
  return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT';
}

/** Pure mapping so it can be unit tested without a DOM. */
export function keyToAction(
  e: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'altKey' | 'shiftKey'>,
  scope: 'queue' | 'detail',
): ShortcutAction | null {
  if (e.ctrlKey || e.metaKey || e.altKey) return null;
  const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
  if (k === '?') return { type: 'help' };
  const review = REVIEW_KEYS[k];
  if (review && !e.shiftKey) return { type: 'review', status: review };
  if (scope === 'queue') {
    if (k === 'j' || k === 'ArrowDown') return { type: 'next' };
    if (k === 'k' || k === 'ArrowUp') return { type: 'prev' };
    if (k === 'Enter') return { type: 'open' };
    if (k === '/') return { type: 'focus_search' };
  } else {
    if (k === 'd') return { type: 'download' };
    if (k === 'Escape') return { type: 'back' };
  }
  return null;
}

/** Document-level shortcuts, disabled while typing or while a modal dialog is open. */
export function useShortcuts(
  scope: 'queue' | 'detail',
  handler: (a: ShortcutAction) => void,
  enabled = true,
): void {
  const ref = useRef(handler);
  useEffect(() => {
    ref.current = handler;
  });
  useEffect(() => {
    if (!enabled) return;
    function onKey(e: KeyboardEvent) {
      if (e.defaultPrevented || e.repeat) return;
      if (isTypingTarget(e.target)) return;
      if (document.querySelector('[aria-modal="true"]')) return;
      // Enter on a focused control (link/button) keeps its native behaviour.
      if (e.key === 'Enter' && e.target instanceof HTMLElement && e.target !== document.body) {
        const t = e.target.tagName;
        if (t === 'A' || t === 'BUTTON') return;
      }
      const action = keyToAction(e, scope);
      if (!action) return;
      e.preventDefault();
      ref.current(action);
    }
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('keydown', onKey);
    };
  }, [scope, enabled]);
}
