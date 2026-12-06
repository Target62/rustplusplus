import { describe, expect, it } from 'vitest';
import { isTypingTarget, keyToAction } from '../shortcuts';

const k = (key: string, mods: Partial<KeyboardEvent> = {}) => ({
  key,
  ctrlKey: false,
  metaKey: false,
  altKey: false,
  shiftKey: false,
  ...mods,
});

describe('keyToAction', () => {
  it('queue scope', () => {
    expect(keyToAction(k('j'), 'queue')).toEqual({ type: 'next' });
    expect(keyToAction(k('ArrowDown'), 'queue')).toEqual({ type: 'next' });
    expect(keyToAction(k('k'), 'queue')).toEqual({ type: 'prev' });
    expect(keyToAction(k('Enter'), 'queue')).toEqual({ type: 'open' });
    expect(keyToAction(k('a'), 'queue')).toEqual({ type: 'review', status: 'approved' });
    expect(keyToAction(k('r'), 'queue')).toEqual({ type: 'review', status: 'rejected' });
    expect(keyToAction(k('e'), 'queue')).toEqual({ type: 'review', status: 'needs_edit' });
    expect(keyToAction(k('?', { shiftKey: true }), 'queue')).toEqual({ type: 'help' });
    expect(keyToAction(k('/'), 'queue')).toEqual({ type: 'focus_search' });
  });

  it('is case-insensitive for letters but ignores Shift+letter and modifier combos', () => {
    expect(keyToAction(k('A'), 'queue')).toEqual({ type: 'review', status: 'approved' });
    expect(keyToAction(k('A', { shiftKey: true }), 'queue')).toBeNull();
    expect(keyToAction(k('r', { ctrlKey: true }), 'queue')).toBeNull(); // Ctrl+R reloads
    expect(keyToAction(k('a', { metaKey: true }), 'queue')).toBeNull();
    expect(keyToAction(k('e', { altKey: true }), 'queue')).toBeNull();
  });

  it('detail scope reviews but does not navigate the list', () => {
    expect(keyToAction(k('a'), 'detail')).toEqual({ type: 'review', status: 'approved' });
    expect(keyToAction(k('d'), 'detail')).toEqual({ type: 'download' });
    expect(keyToAction(k('Escape'), 'detail')).toEqual({ type: 'back' });
    expect(keyToAction(k('j'), 'detail')).toBeNull();
    expect(keyToAction(k('Enter'), 'detail')).toBeNull();
  });
});

describe('isTypingTarget', () => {
  it('flags text controls only', () => {
    expect(isTypingTarget(document.createElement('input'))).toBe(true);
    expect(isTypingTarget(document.createElement('textarea'))).toBe(true);
    expect(isTypingTarget(document.createElement('select'))).toBe(true);
    expect(isTypingTarget(document.createElement('button'))).toBe(false);
    expect(isTypingTarget(document.body)).toBe(false);
    expect(isTypingTarget(null)).toBe(false);
  });
});
