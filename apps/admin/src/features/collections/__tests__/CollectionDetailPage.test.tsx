import { beforeEach, describe, expect, it, vi } from 'vitest';
import { Route, Routes } from 'react-router-dom';
import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { resetCapabilities } from '../../../api/capabilities';
import type { AdminClipItem, CollectionDetail } from '../../../api/contracts';
import itemJson from '../../../api/__fixtures__/admin/admin_clip_item.json';
import { jsonResponse, renderSignedIn, type Call } from '../../../test/harness';
import { CollectionDetailPage } from '../CollectionDetailPage';

const CID = '01920000-0000-7000-8000-000000000c01';

function clip(n: number, title: string): AdminClipItem {
  const base = structuredClone(itemJson) as AdminClipItem;
  base.clip.id = `01920000-0000-7000-8000-0000000000c${n}`;
  if (base.clip.highlight) base.clip.highlight.title = title;
  return base;
}

const A = clip(1, 'Alpha play');
const B = clip(2, 'Bravo play');
const C = clip(3, 'Charlie play');

function detail(items: AdminClipItem[], name = 'Week 3 recap'): CollectionDetail {
  return {
    collection: {
      id: CID,
      name,
      description: 'best of',
      created_by: null,
      created_at: 1,
      item_count: items.length,
    },
    items,
  };
}

/** A stateful stand-in for the backend collection endpoints. */
function backend(over?: (c: Call) => Response | undefined) {
  let items = [A, B, C];
  let name = 'Week 3 recap';
  const handler = (c: Call) => {
    const o = over?.(c);
    if (o) return o;
    if (c.path === `/v1/admin/collections/${CID}`) {
      if (c.method === 'GET') return jsonResponse(200, detail(items, name));
      if (c.method === 'PATCH') {
        name = (c.body as { name?: string }).name ?? name;
        return jsonResponse(200, detail(items, name).collection);
      }
      if (c.method === 'DELETE') return jsonResponse(204, null);
    }
    if (c.path === `/v1/admin/collections/${CID}/items` && c.method === 'PUT') {
      const ids = (c.body as { clip_ids: string[] }).clip_ids;
      items = ids.flatMap((id) => items.filter((i) => i.clip.id === id));
      return jsonResponse(200, detail(items, name));
    }
    const del = /^\/v1\/admin\/collections\/[^/]+\/items\/([^/]+)$/.exec(c.path);
    if (del && c.method === 'DELETE') {
      items = items.filter((i) => i.clip.id !== del[1]);
      return jsonResponse(204, null);
    }
    return undefined;
  };
  return { handler };
}

function renderPage(handler: (c: Call) => Response | undefined) {
  return renderSignedIn(
    <Routes>
      <Route path="/collections/:id" element={<CollectionDetailPage />} />
      <Route path="/collections" element={<p>collections list</p>} />
    </Routes>,
    { roles: ['player', 'editor'], handler, route: `/collections/${CID}` },
  );
}

const titles = () =>
  screen
    .getAllByRole('link')
    .map((l) => l.textContent)
    .filter((t) => /play$/.test(t));

beforeEach(() => {
  resetCapabilities();
});

describe('collection ordering', () => {
  it('moves a clip down with the keyboard-accessible buttons and PUTs the new order', async () => {
    const user = userEvent.setup();
    const { calls } = renderPage(backend().handler);
    await screen.findByText('Alpha play');
    expect(titles()).toEqual(['Alpha play', 'Bravo play', 'Charlie play']);

    await user.click(screen.getByRole('button', { name: 'Move Alpha play down' }));
    await waitFor(() => {
      expect(titles()).toEqual(['Bravo play', 'Alpha play', 'Charlie play']);
    });
    const put = calls.find((c) => c.method === 'PUT');
    expect(put?.path).toBe(`/v1/admin/collections/${CID}/items`);
    expect((put?.body as { clip_ids: string[] }).clip_ids).toEqual([
      B.clip.id,
      A.clip.id,
      C.clip.id,
    ]);
    // the screen reader gets told where it went
    await waitFor(() => {
      expect(screen.getByText('Moved Alpha play to position 2 of 3')).toBeInTheDocument();
    });
  });

  it('disables moving past the ends', async () => {
    renderPage(backend().handler);
    await screen.findByText('Alpha play');
    expect(screen.getByRole('button', { name: 'Move Alpha play up' })).toBeDisabled();
    expect(screen.getByRole('button', { name: 'Move Charlie play down' })).toBeDisabled();
  });

  it('drag and drop reorders too', async () => {
    const { calls } = renderPage(backend().handler);
    await screen.findByText('Alpha play');
    const rows = screen.getAllByRole('row').slice(1);
    const handle = within(rows[0] as HTMLElement).getByRole('button', {
      name: 'Drag to reorder Alpha play',
    });
    const dataTransfer = { setData: () => undefined, effectAllowed: '', dropEffect: '' };
    fireEvent.dragStart(handle, { dataTransfer });
    fireEvent.dragOver(rows[2] as HTMLElement, { dataTransfer });
    fireEvent.drop(rows[2] as HTMLElement, { dataTransfer });
    await waitFor(() => {
      expect(calls.find((c) => c.method === 'PUT')).toBeDefined();
    });
    expect(
      (calls.find((c) => c.method === 'PUT')?.body as { clip_ids: string[] }).clip_ids,
    ).toEqual([B.clip.id, C.clip.id, A.clip.id]);
  });

  it('rolls back and explains when the backend predates reordering (405)', async () => {
    const user = userEvent.setup();
    renderPage(
      backend((c) =>
        c.method === 'PUT'
          ? new Response(null, { status: 405, statusText: 'Method Not Allowed' })
          : undefined,
      ).handler,
    );
    await screen.findByText('Alpha play');
    await user.click(screen.getByRole('button', { name: 'Move Alpha play down' }));
    expect(await screen.findAllByText(/backend is older than the console/i)).not.toHaveLength(0);
    expect(titles()).toEqual(['Alpha play', 'Bravo play', 'Charlie play']);
    // controls are switched off afterwards
    expect(screen.getByRole('button', { name: 'Move Bravo play down' })).toBeDisabled();
  });
});

describe('collection rename / delete / remove', () => {
  async function rename(to: string) {
    const user = userEvent.setup();
    await screen.findByText('Alpha play');
    await user.click(screen.getByRole('button', { name: 'Rename' }));
    const dialog = screen.getByRole('dialog');
    const name = within(dialog).getByLabelText('Name');
    await user.clear(name);
    await user.type(name, to);
    await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  }

  it('writes the decoded PATCH response (server-normalised name) into the cache', async () => {
    let patched = false;
    const { qc } = renderPage(
      backend((c) => {
        if (c.method === 'PATCH') {
          patched = true;
          return jsonResponse(200, detail([A, B, C], 'Server Name').collection);
        }
        // hold the post-write refetch so only the decoded PATCH value can be in the cache
        if (patched && c.method === 'GET' && c.path === `/v1/admin/collections/${CID}`) {
          return new Promise<Response>(() => undefined) as unknown as Response;
        }
        return undefined;
      }).handler,
    );
    await rename('client name');
    await waitFor(() => {
      expect(qc.getQueryData<CollectionDetail>(['collection', CID])?.collection.name).toBe(
        'Server Name',
      );
    });
  });

  it('treats a PATCH response that does not decode as success and refetches server truth', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    const be = backend();
    // the stateful backend applies the write, but the response body is from a newer contract
    const { qc, calls } = renderPage((c) => {
      const real = be.handler(c);
      return c.method === 'PATCH' ? jsonResponse(200, { id: CID, name: 42 }) : real;
    });
    await rename('Garbage');
    await waitFor(() => {
      expect(qc.getQueryData<CollectionDetail>(['collection', CID])?.collection.name).toBe(
        'Garbage',
      );
    });
    expect(screen.queryByRole('alert')).toBeNull();
    expect(
      calls.filter((c) => c.method === 'GET' && c.path === `/v1/admin/collections/${CID}`).length,
    ).toBeGreaterThanOrEqual(2);
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
  });

  it('renames through PATCH with only the changed fields set', async () => {
    const user = userEvent.setup();
    const { calls } = renderPage(backend().handler);
    await screen.findByText('Alpha play');
    await user.click(screen.getByRole('button', { name: 'Rename' }));
    const dialog = screen.getByRole('dialog');
    const name = within(dialog).getByLabelText('Name');
    await user.clear(name);
    await user.type(name, 'Finals recap');
    await user.click(within(dialog).getByRole('button', { name: 'Save' }));
    await waitFor(() => {
      expect(calls.find((c) => c.method === 'PATCH')).toBeDefined();
    });
    expect(calls.find((c) => c.method === 'PATCH')?.body).toEqual({
      name: 'Finals recap',
      description: 'best of',
    });
    expect(await screen.findByRole('heading', { name: 'Finals recap' })).toBeInTheDocument();
  });

  it('deletes after confirmation and returns to the list', async () => {
    const user = userEvent.setup();
    const { calls } = renderPage(backend().handler);
    await screen.findByText('Alpha play');
    await user.click(screen.getByRole('button', { name: 'Delete' }));
    expect(calls.some((c) => c.method === 'DELETE')).toBe(false);
    await user.click(screen.getByRole('button', { name: 'Delete collection' }));
    await screen.findByText('collections list');
    expect(calls.find((c) => c.method === 'DELETE')?.path).toBe(`/v1/admin/collections/${CID}`);
  });

  it('removes a single clip', async () => {
    const user = userEvent.setup();
    const { calls } = renderPage(backend().handler);
    await screen.findByText('Bravo play');
    await user.click(screen.getByRole('button', { name: 'Remove Bravo play from collection' }));
    await waitFor(() => {
      expect(screen.queryByText('Bravo play')).toBeNull();
    });
    expect(calls.find((c) => c.method === 'DELETE')?.path).toBe(
      `/v1/admin/collections/${CID}/items/${B.clip.id}`,
    );
  });

  it('a real 404 not_found is an error, not "unsupported"', async () => {
    const user = userEvent.setup();
    renderPage(
      backend((c) =>
        c.method === 'PATCH'
          ? jsonResponse(404, { code: 'not_found', message: 'gone' })
          : undefined,
      ).handler,
    );
    await screen.findByText('Alpha play');
    await user.click(screen.getByRole('button', { name: 'Rename' }));
    const dialog = screen.getByRole('dialog');
    await user.type(within(dialog).getByLabelText('Name'), '!');
    await user.click(within(dialog).getByRole('button', { name: 'Save' }));
    expect(await within(dialog).findByRole('alert')).toHaveTextContent('gone');
    expect(screen.queryByText(/backend is older/i)).toBeNull();
  });
});
