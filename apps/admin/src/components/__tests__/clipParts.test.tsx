import type { ReactElement } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render } from '@testing-library/react';
import type { AdminClipItem } from '../../api/contracts';
import itemJson from '../../api/__fixtures__/admin/admin_clip_item.json';
import { ClipThumb, HoverPreview, previewPlacement, resetThumbRefetchGuard } from '../clipParts';

function withThumb(url: string): AdminClipItem {
  const i = structuredClone(itemJson) as AdminClipItem;
  i.thumbnail_url = url;
  return i;
}

function setup(ui: (item: AdminClipItem) => ReactElement, item: AdminClipItem) {
  const qc = new QueryClient();
  const spy = vi.spyOn(qc, 'invalidateQueries');
  spy.mockImplementation(() => Promise.resolve());
  const calls = {
    get length() {
      return spy.mock.calls.length;
    },
  };
  const utils = render(<QueryClientProvider client={qc}>{ui(item)}</QueryClientProvider>);
  return { ...utils, qc, calls, spy, ui };
}

beforeEach(() => {
  resetThumbRefetchGuard();
});

describe('thumbnail expiry refetch', () => {
  it('refetches the owning queries once on error, then shows the glyph', () => {
    const item = withThumb('https://cdn.example.test/a.jpg?X-Amz-Expires=600');
    const { container, spy } = setup((i) => <ClipThumb item={i} />, item);
    fireEvent.error(container.querySelector('.thumb-img') as Element);
    expect(spy.mock.calls.map((c) => c[0]?.queryKey)).toEqual([
      ['queue'],
      ['collection'],
      ['clip', item.clip.id],
    ]);
    expect(container.querySelector('.thumb-img')).toBeNull();
    expect(container.querySelector('.thumb-art')).not.toBeNull();
  });

  it('swaps the image back in for a fresh URL; each URL is refetched for at most once', () => {
    const item = withThumb('https://cdn.example.test/a.jpg?sig=1');
    const { container, calls, rerender, qc, ui } = setup((i) => <ClipThumb item={i} />, item);
    fireEvent.error(container.querySelector('.thumb-img') as Element);
    expect(calls).toHaveLength(3);
    const fresh = { ...item, thumbnail_url: 'https://cdn.example.test/a.jpg?sig=2' };
    rerender(<QueryClientProvider client={qc}>{ui(fresh)}</QueryClientProvider>);
    const img = container.querySelector('.thumb-img');
    expect(img?.getAttribute('src')).toContain('sig=2');
    fireEvent.error(img as Element);
    expect(calls).toHaveLength(6);
    rerender(<QueryClientProvider client={qc}>{ui(item)}</QueryClientProvider>);
    // sig=1 was already refetched for; remounting it and failing again must not loop
    fireEvent.error(container.querySelector('.thumb-img') as Element);
    expect(calls).toHaveLength(6);
    expect(container.querySelector('.thumb-art')).not.toBeNull();
  });

  it('does not loop when the same URL comes back after a remount', () => {
    const item = withThumb('https://cdn.example.test/same.jpg');
    const first = setup((i) => <ClipThumb item={i} />, item);
    fireEvent.error(first.container.querySelector('.thumb-img') as Element);
    expect(first.calls).toHaveLength(3);
    first.unmount();
    const second = setup((i) => <ClipThumb item={i} />, item);
    fireEvent.error(second.container.querySelector('.thumb-img') as Element);
    expect(second.calls).toHaveLength(0);
  });

  it('the hover preview shares the guard with the thumbnail', () => {
    const item = withThumb('https://cdn.example.test/h.jpg');
    const { container, calls } = setup((i) => <HoverPreview item={i} />, item);
    fireEvent.error(container.querySelector('.hover-preview img') as Element);
    expect(calls).toHaveLength(3);
    expect(container.querySelector('.hover-preview')).toBeNull();
  });
});

describe('hover preview placement', () => {
  it('previewPlacement: below by default, above only when it fits above and not below', () => {
    expect(previewPlacement({ top: 100, bottom: 140 }, 800)).toBe('below');
    expect(previewPlacement({ top: 700, bottom: 740 }, 800)).toBe('above');
    expect(previewPlacement({ top: 20, bottom: 60 }, 120)).toBe('below');
  });

  function rowWithPreview(rect: { top: number; bottom: number }) {
    const item = withThumb('https://cdn.example.test/p.jpg');
    const utils = render(
      <QueryClientProvider client={new QueryClient()}>
        <table>
          <tbody>
            <tr>
              <td className="col-clip">
                <a href="#x">clip</a>
                <HoverPreview item={item} />
              </td>
            </tr>
          </tbody>
        </table>
      </QueryClientProvider>,
    );
    const td = utils.container.querySelector('td') as HTMLElement;
    td.getBoundingClientRect = () => ({
      ...rect,
      x: 0,
      y: rect.top,
      left: 0,
      right: 200,
      width: 200,
      height: rect.bottom - rect.top,
      toJSON: () => ({}),
    });
    return { ...utils, td, tr: utils.container.querySelector('tr') as HTMLElement };
  }

  it('flips above on row hover near the viewport bottom, and stays below otherwise', () => {
    window.innerHeight = 600;
    const near = rowWithPreview({ top: 540, bottom: 580 });
    const el = near.container.querySelector('.hover-preview') as HTMLElement;
    expect(el.dataset.placement).toBe('below');
    fireEvent.mouseEnter(near.tr);
    expect(el.dataset.placement).toBe('above');
    near.unmount();
    const top = rowWithPreview({ top: 100, bottom: 140 });
    fireEvent.mouseEnter(top.tr);
    const el2 = top.container.querySelector('.hover-preview') as HTMLElement;
    expect(el2.dataset.placement).toBe('below');
  });

  it('measures on keyboard focus too and stays aria-hidden with an empty alt', () => {
    window.innerHeight = 600;
    const { container, td } = rowWithPreview({ top: 540, bottom: 580 });
    fireEvent.focusIn(td.querySelector('a') as Element);
    const el = container.querySelector('.hover-preview') as HTMLElement;
    expect(el.dataset.placement).toBe('above');
    expect(el.getAttribute('aria-hidden')).toBe('true');
    expect(el.querySelector('img')?.getAttribute('alt')).toBe('');
  });
});
