import type { ReactElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { QueryClient, QueryClientProvider, type Query } from '@tanstack/react-query';
import { act, fireEvent, render } from '@testing-library/react';
import type { AdminClipItem } from '../../api/contracts';
import itemJson from '../../api/__fixtures__/admin/admin_clip_item.json';
import {
  ClipThumb,
  HoverPreview,
  THUMB_REFETCH_COOLDOWN_MS,
  previewPlacement,
  refetchExpiredThumb,
  resetThumbRefetchGuard,
} from '../clipParts';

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
  vi.useFakeTimers({ toFake: ['Date'] });
});

afterEach(() => {
  vi.useRealTimers();
});

const flush = () => act(() => Promise.resolve());

describe('thumbnail expiry refetch', () => {
  it('refetches the queries holding the clip once on error, without cancelling, then shows the glyph', async () => {
    const item = withThumb('https://cdn.example.test/a.jpg?X-Amz-Expires=600');
    const { container, spy } = setup((i) => <ClipThumb item={i} />, item);
    fireEvent.error(container.querySelector('.thumb-img') as Element);
    await flush();
    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy.mock.calls[0]?.[1]).toEqual({ cancelRefetch: false });
    const pred = spy.mock.calls[0]?.[0]?.predicate;
    expect(pred).toBeDefined();
    const q = (key: unknown[], data: unknown) =>
      ({ queryKey: key, state: { data } }) as unknown as Query;
    expect(pred?.(q(['clip', item.clip.id], undefined))).toBe(true);
    expect(pred?.(q(['clip', 'other'], undefined))).toBe(false);
    expect(pred?.(q(['queue', 1], { items: [item] }))).toBe(true);
    expect(pred?.(q(['collection', 'c'], { collection: {}, items: [item] }))).toBe(true);
    expect(pred?.(q(['queue', 1], { items: [] }))).toBe(false);
    expect(pred?.(q(['servers'], { items: [item] }))).toBe(false);
    expect(container.querySelector('.thumb-img')).toBeNull();
    expect(container.querySelector('.thumb-art')).not.toBeNull();
  });

  it('a fresh URL that also fails does not refetch again within the cooldown', async () => {
    const item = withThumb('https://cdn.example.test/a.jpg?sig=1');
    const { container, spy, rerender, qc, ui } = setup((i) => <ClipThumb item={i} />, item);
    fireEvent.error(container.querySelector('.thumb-img') as Element);
    await flush();
    expect(spy).toHaveBeenCalledTimes(1);
    // the refetch presigned a new URL; it fails as well
    const fresh = { ...item, thumbnail_url: 'https://cdn.example.test/a.jpg?sig=2' };
    rerender(<QueryClientProvider client={qc}>{ui(fresh)}</QueryClientProvider>);
    fireEvent.error(container.querySelector('.thumb-img') as Element);
    await flush();
    expect(spy).toHaveBeenCalledTimes(1);
    expect(container.querySelector('.thumb-art')).not.toBeNull();
    // and a third URL later, still inside the cooldown
    vi.setSystemTime(Date.now() + THUMB_REFETCH_COOLDOWN_MS - 1000);
    const third = { ...item, thumbnail_url: 'https://cdn.example.test/a.jpg?sig=3' };
    rerender(<QueryClientProvider client={qc}>{ui(third)}</QueryClientProvider>);
    fireEvent.error(container.querySelector('.thumb-img') as Element);
    await flush();
    expect(spy).toHaveBeenCalledTimes(1);
  });

  it('refetches again once the cooldown has passed', async () => {
    const item = withThumb('https://cdn.example.test/a.jpg?sig=1');
    const { container, spy, rerender, qc, ui } = setup((i) => <ClipThumb item={i} />, item);
    fireEvent.error(container.querySelector('.thumb-img') as Element);
    await flush();
    vi.setSystemTime(Date.now() + THUMB_REFETCH_COOLDOWN_MS + 1);
    const fresh = { ...item, thumbnail_url: 'https://cdn.example.test/a.jpg?sig=2' };
    rerender(<QueryClientProvider client={qc}>{ui(fresh)}</QueryClientProvider>);
    fireEvent.error(container.querySelector('.thumb-img') as Element);
    await flush();
    expect(spy).toHaveBeenCalledTimes(2);
  });

  it('does not loop when the same URL comes back after a remount', async () => {
    const item = withThumb('https://cdn.example.test/same.jpg');
    const first = setup((i) => <ClipThumb item={i} />, item);
    fireEvent.error(first.container.querySelector('.thumb-img') as Element);
    await flush();
    expect(first.spy).toHaveBeenCalledTimes(1);
    first.unmount();
    const second = setup((i) => <ClipThumb item={i} />, item);
    fireEvent.error(second.container.querySelector('.thumb-img') as Element);
    await flush();
    expect(second.spy).toHaveBeenCalledTimes(0);
  });

  it('coalesces 20 failing thumbnails into one invalidation', async () => {
    const qc = new QueryClient();
    const spy = vi.spyOn(qc, 'invalidateQueries').mockImplementation(() => Promise.resolve());
    const items = Array.from({ length: 20 }, (_, n) => {
      const i = withThumb(`https://cdn.example.test/${n}.jpg`);
      i.clip.id = `clip-${n}`;
      return i;
    });
    const { container } = render(
      <QueryClientProvider client={qc}>
        {items.map((i) => (
          <ClipThumb key={i.clip.id} item={i} />
        ))}
      </QueryClientProvider>,
    );
    for (const img of container.querySelectorAll('.thumb-img')) fireEvent.error(img);
    await flush();
    expect(spy).toHaveBeenCalledTimes(1);
    const pred = spy.mock.calls[0]?.[0]?.predicate;
    expect(pred?.({ queryKey: ['clip', 'clip-19'], state: {} } as unknown as Query)).toBe(true);
  });

  it('does not cancel an in-flight list fetch', async () => {
    const item = withThumb('https://cdn.example.test/f.jpg');
    const qc = new QueryClient();
    let started = 0;
    let cancelled = 0;
    let release: (v: { items: AdminClipItem[] }) => void = () => undefined;
    const fetchPage = ({ signal }: { signal: AbortSignal }) => {
      started += 1;
      signal.addEventListener('abort', () => {
        cancelled += 1;
      });
      return new Promise<{ items: AdminClipItem[] }>((r) => {
        release = r;
      });
    };
    const inflight = qc.query({ queryKey: ['queue', 1], queryFn: fetchPage });
    await flush();
    expect(started).toBe(1);
    qc.setQueryData(['queue', 'seed'], { items: [item] });
    refetchExpiredThumb(qc, item.clip.id);
    await flush();
    expect(started).toBe(1);
    expect(cancelled).toBe(0);
    release({ items: [item] });
    await inflight;
  });

  it('the hover preview shares the guard with the thumbnail', async () => {
    const item = withThumb('https://cdn.example.test/h.jpg');
    const { container, spy } = setup((i) => <HoverPreview item={i} />, item);
    fireEvent.error(container.querySelector('.hover-preview img') as Element);
    await flush();
    expect(spy).toHaveBeenCalledTimes(1);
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
