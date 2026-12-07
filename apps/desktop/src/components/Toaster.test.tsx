import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import clipList from '../lib/__fixtures__/clip_list.json';
import { CommandError } from '../lib/api';
import type { ClipList } from '../lib/contracts';
import { TOAST_LIMIT, pushToast, toastError, toastStore } from '../state/app';
import { emitEvent, setupApp } from '../test/harness';
import { TOAST_MS, Toaster } from './Toaster';

const clip = (clipList as unknown as ClipList).items[0];

beforeEach(() => {
  toastStore.set([]);
});
afterEach(() => {
  vi.useRealTimers();
});

describe('Toaster', () => {
  it('shows a notice and dismisses it on request', () => {
    render(<Toaster />);
    act(() => {
      pushToast({
        level: 'info',
        title: 'Replay buffer started',
        body: 'Recording the last 2 minutes.',
      });
    });
    const region = screen.getByRole('region', { name: 'Notifications' });
    expect(within(region).getByText('Replay buffer started')).toBeInTheDocument();
    fireEvent.click(within(region).getByRole('button', { name: 'Dismiss notification' }));
    expect(within(region).queryByText('Replay buffer started')).not.toBeInTheDocument();
  });

  it('auto-dismisses after the level duration and pauses while hovered', () => {
    vi.useFakeTimers();
    render(<Toaster />);
    act(() => {
      pushToast({ level: 'info', title: 'First', body: '' });
    });
    const toast = screen.getByText('First').closest('li');
    if (!toast) throw new Error('toast missing');
    fireEvent.mouseEnter(toast);
    act(() => {
      vi.advanceTimersByTime(TOAST_MS.info * 2);
    });
    expect(screen.getByText('First')).toBeInTheDocument();
    fireEvent.mouseLeave(toast);
    act(() => {
      vi.advanceTimersByTime(TOAST_MS.info);
    });
    expect(screen.queryByText('First')).not.toBeInTheDocument();
  });

  it('keeps at most TOAST_LIMIT toasts, dropping the oldest', () => {
    render(<Toaster />);
    act(() => {
      for (let i = 0; i < TOAST_LIMIT + 2; i += 1)
        pushToast({ level: 'info', title: `Toast ${i}`, body: '' });
    });
    expect(screen.queryByText('Toast 0')).not.toBeInTheDocument();
    expect(screen.queryByText('Toast 1')).not.toBeInTheDocument();
    expect(screen.getByText(`Toast ${TOAST_LIMIT + 1}`)).toBeInTheDocument();
  });

  it('clip-saved toasts show the duration and open the clip', () => {
    if (!clip) throw new Error('fixture missing');
    render(<Toaster />);
    act(() => {
      pushToast({ level: 'success', title: 'Clip saved', body: clip.title, clip });
    });
    expect(screen.getByText('0:26')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'View' }));
    expect(window.location.hash).toBe(`#/clips/${clip.id}`);
    expect(screen.queryByText('Clip saved')).not.toBeInTheDocument();
  });

  it('reports disconnected components as warnings, not errors', () => {
    render(<Toaster />);
    act(() => {
      toastError(
        'Replay buffer unavailable',
        new CommandError({ code: 'recorder_unavailable', message: 'The recorder is not running.' }),
      );
      toastError(
        'Could not delete',
        new CommandError({ code: 'io', message: 'Access is denied.' }),
      );
    });
    expect(screen.getByText('Replay buffer unavailable').closest('li')).toHaveClass(
      'toast--warning',
    );
    expect(screen.getByText('Could not delete').closest('li')).toHaveClass('toast--error');
  });
});

describe('core notices', () => {
  it('shows the "sign-in not saved" warning the core sends (D17-09)', async () => {
    const teardown = await setupApp('live');
    try {
      render(<Toaster />);
      act(() => {
        emitEvent('app://notification', {
          level: 'warning',
          title: "Couldn't save your sign-in",
          body:
            "You're still signed in, but Windows couldn't store your sign-in. CSL Capture keeps " +
            "trying; if it can't, you may need to sign in again after restarting.",
        });
      });
      const region = screen.getByRole('region', { name: 'Notifications' });
      const toast = within(region).getByText("Couldn't save your sign-in").closest('li');
      expect(toast).toHaveClass('toast--warning');
      expect(toast).toHaveTextContent('you may need to sign in again after restarting');
    } finally {
      teardown();
    }
  });
});
