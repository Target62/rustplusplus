import { describe, expect, it } from 'vitest';
import { fireEvent, screen, waitFor } from '@testing-library/react';
import type { AdminClipItem } from '../../../api/contracts';
import itemJson from '../../../api/__fixtures__/admin/admin_clip_item.json';
import { jsonResponse, renderSignedIn } from '../../../test/harness';
import { QueuePage } from '../QueuePage';

function item(title: string): AdminClipItem {
  const base = structuredClone(itemJson) as AdminClipItem;
  if (base.clip.highlight) base.clip.highlight.title = title;
  return base;
}

const serve = (i: AdminClipItem) => (c: { path: string }) =>
  c.path === '/v1/admin/highlights'
    ? jsonResponse(200, { items: [i], next_cursor: null })
    : undefined;

describe('QueuePage: thumbnails and assignee names', () => {
  it('table: hover preview is the thumbnail image only (never a video); editor name from the DTO', async () => {
    const i = item('Thumb clip');
    i.thumbnail_url = 'https://cdn.example.test/t3.jpg';
    i.assigned_editor = '01920000-0000-7000-8000-0000000000e1';
    i.assigned_editor_name = 'Jonas Keil';
    const { container } = renderSignedIn(<QueuePage />, { roles: ['editor'], handler: serve(i) });
    await screen.findByText('Thumb clip');
    expect(screen.getByText('Jonas Keil')).toBeInTheDocument();
    expect(container.querySelector('.hover-preview img')?.getAttribute('src')).toBe(
      'https://cdn.example.test/t3.jpg',
    );
    expect(container.querySelector('video')).toBeNull();
  });

  it('no thumbnail_url: no preview element at all (older backend)', async () => {
    const i = item('Plain clip');
    const { container } = renderSignedIn(<QueuePage />, { roles: ['editor'], handler: serve(i) });
    await screen.findByText('Plain clip');
    expect(container.querySelector('.hover-preview')).toBeNull();
  });

  it('grid: shows the thumbnail and falls back to the glyph tile when it fails to load', async () => {
    const i = item('Grid clip');
    i.thumbnail_url = 'https://cdn.example.test/t4.jpg';
    const { container } = renderSignedIn(<QueuePage />, {
      roles: ['editor'],
      route: '/?view=grid',
      handler: serve(i),
    });
    await screen.findByText('Grid clip');
    const img = container.querySelector('.thumb-img');
    expect(img).not.toBeNull();
    fireEvent.error(img as Element);
    await waitFor(() => {
      expect(container.querySelector('.thumb-img')).toBeNull();
    });
    expect(container.querySelector('.thumb-art')).not.toBeNull();
  });
});
