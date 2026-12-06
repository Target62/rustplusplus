import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it } from 'vitest';
import { authEventStore, statusStore, toastStore } from '../state/app';
import { setupApp } from '../test/harness';
import { Tournament } from './Tournament';

let teardown: () => void = () => undefined;
afterEach(() => teardown());

describe('Tournament (ADR-0012: no enemy information during live rounds)', () => {
  it('shows score and round but no players-alive counts', async () => {
    teardown = await setupApp('live');
    const { container } = render(<Tournament />);
    expect(await screen.findByText('Round 9')).toBeInTheDocument();
    expect(screen.queryByRole('img', { name: /alive/i })).not.toBeInTheDocument();
    expect(container.querySelector('.pip, .pips')).toBeNull();
    expect(container.textContent).not.toMatch(/alive/i);
    // Even if a payload carried `alive`, nothing renders it.
    const live = statusStore.get()?.live_match;
    expect(live).toBeTruthy();
    if (!live) return;
    act(() => {
      statusStore.set((s) =>
        s
          ? { ...s, live_match: { ...live, teams: live.teams.map((t) => ({ ...t, alive: 2 })) } }
          : s,
      );
    });
    expect(container.textContent).not.toMatch(/alive/i);
  });

  it('labels the feed as round results and own highlights, without a kill feed', async () => {
    teardown = await setupApp('live');
    render(<Tournament />);
    expect(await screen.findByText('Round results & your highlights')).toBeInTheDocument();
    expect(
      screen.getByText(/kills and enemy information are never shown during a live round/),
    ).toBeInTheDocument();
    expect(screen.queryByText(/Kills & highlights/)).not.toBeInTheDocument();
  });
});

describe('Tournament sign-in', () => {
  it('closes the device-code dialog when the core reports the outcome', async () => {
    teardown = await setupApp('signed_out');
    const user = userEvent.setup();
    render(<Tournament />);
    await user.click(await screen.findByRole('button', { name: /Sign in with Steam/ }));
    expect(await screen.findByRole('dialog', { name: 'Finish signing in' })).toBeInTheDocument();
    await waitFor(() => expect(authEventStore.get()?.state).toBe('pending'));

    act(() => {
      authEventStore.set({ state: 'denied' });
    });
    await waitFor(() =>
      expect(screen.queryByRole('dialog', { name: 'Finish signing in' })).not.toBeInTheDocument(),
    );
    expect(toastStore.get().some((t) => t.title === 'Sign-in cancelled')).toBe(true);
  });
});
