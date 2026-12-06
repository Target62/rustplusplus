import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { settingsStore, toastStore } from '../state/app';
import { setupApp } from '../test/harness';
import { Settings } from './Settings';

let teardown: () => void = () => undefined;
afterEach(() => teardown());

describe('Settings form', () => {
  beforeEach(async () => {
    teardown = await setupApp('live');
  });

  it('validates on edit, blocks save, and points at the section with errors', async () => {
    const user = userEvent.setup();
    render(<Settings section="video" />);
    const fps = await screen.findByLabelText('Frame rate', { selector: 'input' });
    await user.clear(fps);
    await user.type(fps, '500');

    expect(await screen.findByText('Must be between 30 and 240 fps.')).toBeInTheDocument();
    expect(fps).toHaveAttribute('aria-invalid', 'true');
    const bar = screen.getByRole('region', { name: 'Unsaved changes' });
    expect(bar).toHaveTextContent('Fix 1 invalid value to save');
    expect(within(bar).getByRole('button', { name: /Save changes/ })).toBeDisabled();
    const nav = screen.getByRole('navigation', { name: 'Settings sections' });
    expect(within(nav).getByRole('link', { name: /Video/ })).toHaveTextContent('1');
  });

  it('saves valid edits through save_settings and clears the dirty state', async () => {
    const user = userEvent.setup();
    render(<Settings section="video" />);
    const fps = await screen.findByLabelText('Frame rate', { selector: 'input' });
    await user.click(screen.getByRole('radio', { name: '144' }));
    expect(fps).toHaveValue(144);

    await user.click(screen.getByRole('button', { name: /Save changes/ }));
    await waitFor(() => expect(settingsStore.get()?.video.fps).toBe(144));
    expect(screen.queryByRole('region', { name: 'Unsaved changes' })).not.toBeInTheDocument();
    expect(toastStore.get().some((t) => t.title === 'Settings saved')).toBe(true);
  });

  it('discard restores the stored values', async () => {
    const user = userEvent.setup();
    render(<Settings section="video" />);
    const fps = await screen.findByLabelText('Frame rate', { selector: 'input' });
    await user.click(screen.getByRole('radio', { name: '240' }));
    await user.click(screen.getByRole('button', { name: /Discard/ }));
    expect(fps).toHaveValue(60);
    expect(screen.queryByRole('region', { name: 'Unsaved changes' })).not.toBeInTheDocument();
  });
});

describe('Settings while the recorder is offline', () => {
  beforeEach(async () => {
    teardown = await setupApp('disconnected');
  });

  it('shows honest unavailable states instead of fake devices and levels', async () => {
    render(<Settings section="audio" />);
    expect(await screen.findByText(/Audio device discovery is not connected/)).toBeInTheDocument();
    expect(screen.getAllByText('Unavailable until the recorder runs')).toHaveLength(3);
    for (const meter of screen.getAllByRole('meter')) {
      expect(meter).toHaveAttribute('aria-valuetext', 'Level unavailable');
    }
  });
});
