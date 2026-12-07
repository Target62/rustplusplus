import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it } from 'vitest';
import { authEventStore, statusStore, toastStore } from '../state/app';
import { emitEvent, setupApp } from '../test/harness';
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

/**
 * The login button stays busy (disabled) until the profile query has answered; a click before
 * that is ignored. Wait for the state, not for time (F-38).
 */
async function enabledLoginButton(): Promise<HTMLElement> {
  const button = await screen.findByRole('button', { name: /Login with Steam/ });
  await waitFor(() => expect(button).toBeEnabled());
  return button;
}

describe('Tournament login', () => {
  // F-38: the outcome is driven by the test (`device_auth=manual`: no wall-clock approval timer
  // that a slow run could hit first) and goes through the transport like the core's event.
  it('closes the device-code dialog when the core reports the outcome', async () => {
    teardown = await setupApp('signed_out', { device_auth: 'manual' });
    const user = userEvent.setup();
    render(<Tournament />);
    await user.click(await enabledLoginButton());
    expect(await screen.findByRole('dialog', { name: 'Finish logging in' })).toBeInTheDocument();
    await waitFor(() => expect(authEventStore.get()?.state).toBe('pending'));

    act(() => {
      emitEvent('app://auth', { state: 'denied' });
    });
    await waitFor(() =>
      expect(screen.queryByRole('dialog', { name: 'Finish logging in' })).not.toBeInTheDocument(),
    );
    expect(toastStore.get().some((t) => t.title === 'Login cancelled')).toBe(true);
  });

  // F-38 root cause: the dialog subscribed to outcomes in an effect that runs after it opens. An
  // outcome that arrived before that (a fast core, or a slow test run) was lost and the dialog
  // stayed open. `deny_now` makes that ordering deterministic: `denied` lands before `sign_in`
  // even resolves.
  it('handles an outcome that arrives before the dialog is open', async () => {
    teardown = await setupApp('signed_out', { device_auth: 'deny_now' });
    const user = userEvent.setup();
    render(<Tournament />);
    await user.click(await enabledLoginButton());
    await waitFor(() =>
      expect(toastStore.get().some((t) => t.title === 'Login cancelled')).toBe(true),
    );
    expect(screen.queryByRole('dialog', { name: 'Finish logging in' })).not.toBeInTheDocument();
    expect(authEventStore.get()).toBeNull();
  });

  it('shows the league art and the partner descriptor on the login screen', async () => {
    teardown = await setupApp('signed_out');
    const { container } = render(<Tournament />);
    expect(await screen.findByRole('heading', { name: 'Login with Steam' })).toBeInTheDocument();
    const art = container.querySelector('.login-hero__art');
    expect(art).toHaveAttribute('src', '/brand/league-background.webp');
    expect(art).toHaveAttribute('alt', '');
    expect(screen.getByText('Official CSL partner')).toBeInTheDocument();
    // No Medal wording or League Highlights/XP claims (ADR-0015).
    expect(container.textContent).not.toMatch(/medal|moments|xp\b|clipper/i);
  });
});

describe('Tournament format banner', () => {
  it('shows the format banner for the live match and never map art', async () => {
    teardown = await setupApp('live');
    const { container } = render(<Tournament />);
    await screen.findByText('Round 9');
    const live = statusStore.get()?.live_match;
    expect(live?.format).toBe('5v5');
    expect(screen.getByText('5v5 Quintet')).toBeInTheDocument();
    const img = container.querySelector('.format-banner img');
    expect(img).toHaveAttribute('src', '/brand/banner-5v5-quintet-deadmans.webp');
    expect(img).toHaveAttribute('loading', 'lazy');
    expect(container.querySelector('img[src*="/maps/"], img[src*="map-"]')).toBeNull();
  });

  it('shows no banner when no match is live', async () => {
    teardown = await setupApp('disconnected');
    const { container } = render(<Tournament />);
    await screen.findByText('No match in progress');
    expect(container.querySelector('.format-banner')).toBeNull();
  });
});
