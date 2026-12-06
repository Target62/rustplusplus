import { afterEach, describe, expect, it } from 'vitest';
import type { Unlisten, WindowControls } from './api';
import { installMotionGate, motionPaused, pauseMotionForHide } from './motion';

function controls(): {
  win: WindowControls;
  emit: (shown: boolean) => void;
  stopped: () => boolean;
} {
  let handler: ((shown: boolean) => void) | null = null;
  let stopped = false;
  const noop = () => Promise.resolve();
  const win: WindowControls = {
    minimize: noop,
    toggleMaximize: noop,
    hide: noop,
    watchShown: (onChange): Promise<Unlisten> => {
      handler = onChange;
      return Promise.resolve(() => {
        stopped = true;
      });
    },
  };
  return { win, emit: (shown) => handler?.(shown), stopped: () => stopped };
}

let uninstall: Unlisten = () => undefined;
afterEach(() => uninstall());

describe('motion gate (no animation while the window cannot be seen)', () => {
  it('pauses while the native window is hidden or minimised and resumes when shown', async () => {
    const c = controls();
    uninstall = installMotionGate(c.win);
    await Promise.resolve();
    expect(motionPaused()).toBe(false);
    c.emit(false);
    expect(document.documentElement.dataset.motion).toBe('paused');
    c.emit(true);
    expect(motionPaused()).toBe(false);
  });

  it('pauses immediately before the app hides itself', () => {
    uninstall = installMotionGate(controls().win);
    pauseMotionForHide();
    expect(motionPaused()).toBe(true);
  });

  it('cleans up: stops watching and clears the flag', async () => {
    const c = controls();
    const stop = installMotionGate(c.win);
    await Promise.resolve();
    c.emit(false);
    stop();
    expect(c.stopped()).toBe(true);
    expect(motionPaused()).toBe(false);
  });
});
