import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { setupApp } from '../test/harness';
import { Library } from './Library';

let teardown: () => void = () => undefined;
afterEach(() => teardown());

describe('Clips library', () => {
  beforeEach(async () => {
    teardown = await setupApp('live');
  });

  it('lists clips newest first with count and size', async () => {
    render(<Library />);
    expect(await screen.findByText('Team wipe on the oil rig')).toBeInTheDocument();
    expect(screen.getByText(/^18$/)).toBeInTheDocument();
    const titles = screen.getAllByRole('heading', { level: 3 }).map((h) => h.textContent);
    expect(titles[0]).toBe('Team wipe on the oil rig');
  });

  it('filters by search across titles, teams and tournaments', async () => {
    const user = userEvent.setup();
    render(<Library />);
    await screen.findByText('Team wipe on the oil rig');
    await user.type(screen.getByRole('searchbox', { name: 'Search clips' }), 'clutch');
    await waitFor(() =>
      expect(screen.queryByText('Team wipe on the oil rig')).not.toBeInTheDocument(),
    );
    expect(screen.getByText('1v3 clutch to close round 6')).toBeInTheDocument();
    expect(screen.getByText(/matching/)).toBeInTheDocument();
  });

  it('combines favorites and minimum score filters', async () => {
    const user = userEvent.setup();
    render(<Library />);
    await screen.findByText('Team wipe on the oil rig');
    await user.click(screen.getByRole('button', { name: /Favorites/ }));
    await waitFor(() => expect(screen.queryByText('Headshot from 212 m')).not.toBeInTheDocument());
    for (const card of screen.getAllByRole('article')) {
      expect(within(card).getByRole('img', { name: 'Favorite' })).toBeInTheDocument();
    }
    await user.selectOptions(screen.getByRole('combobox', { name: 'Minimum score' }), '90');
    await waitFor(() =>
      expect(screen.queryByText('1v3 clutch to close round 6')).not.toBeInTheDocument(),
    );
    expect(screen.getByText('Team wipe on the oil rig')).toBeInTheDocument();
  });

  it('explains a filter with no results and clears it', async () => {
    const user = userEvent.setup();
    render(<Library />);
    await screen.findByText('Team wipe on the oil rig');
    await user.type(
      screen.getByRole('searchbox', { name: 'Search clips' }),
      'no such clip anywhere',
    );
    const clear = await screen.findByRole('button', { name: 'Clear filters' });
    await user.click(clear);
    expect(await screen.findByText('Team wipe on the oil rig')).toBeInTheDocument();
  });

  it('multi-selects with checkboxes and confirms bulk delete', async () => {
    const user = userEvent.setup();
    render(<Library />);
    await screen.findByText('Team wipe on the oil rig');
    await user.click(screen.getByRole('checkbox', { name: 'Select Team wipe on the oil rig' }));
    await user.click(screen.getByRole('checkbox', { name: 'Select 1v3 clutch to close round 6' }));
    const bar = screen.getByRole('region', { name: 'Selection' });
    expect(bar).toHaveTextContent(/2\s*selected/);
    await user.click(within(bar).getByRole('button', { name: /Delete/ }));
    const dialog = await screen.findByRole('dialog');
    await user.click(within(dialog).getByRole('button', { name: /Delete/ }));
    await waitFor(() =>
      expect(screen.queryByText('Team wipe on the oil rig')).not.toBeInTheDocument(),
    );
    expect(screen.queryByText('1v3 clutch to close round 6')).not.toBeInTheDocument();
  });
});

describe('Clips library empty state', () => {
  beforeEach(async () => {
    teardown = await setupApp('empty');
  });

  it('explains how clips get created', async () => {
    render(<Library />);
    expect(await screen.findByText('Your highlights will live here')).toBeInTheDocument();
    const steps = screen.getByRole('list', { name: 'How clips are created' });
    expect(within(steps).getAllByRole('listitem')).toHaveLength(3);
    expect(within(steps).getByText('Alt+F10')).toBeInTheDocument();
  });
});
