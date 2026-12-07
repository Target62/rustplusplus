import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it } from 'vitest';
import { toastStore } from '../state/app';
import { setupApp } from '../test/harness';
import { Home } from './Home';

let teardown: () => void = () => undefined;
afterEach(() => teardown());

describe('Home: recorder stopped unexpectedly (F-81)', () => {
  it('links to the crash folder while the recorder restarts after a crash', async () => {
    teardown = await setupApp('crashed');
    const user = userEvent.setup();
    render(<Home />);
    expect(await screen.findByText(/The recorder stopped unexpectedly/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: /Open crash folder/ }));
    await waitFor(() =>
      expect(toastStore.get().some((t) => /open the crashes folder/.test(t.body))).toBe(true),
    );
  });

  it('does not offer it while the recorder is running or was never started', async () => {
    teardown = await setupApp('live');
    const { unmount } = render(<Home />);
    await screen.findByRole('heading', { name: /Recording/ });
    expect(screen.queryByRole('button', { name: /Open crash folder/ })).not.toBeInTheDocument();
    unmount();
    teardown();

    teardown = await setupApp('disconnected');
    render(<Home />);
    await screen.findByRole('heading', { name: /Recorder offline/ });
    expect(screen.queryByRole('button', { name: /Open crash folder/ })).not.toBeInTheDocument();
  });
});
