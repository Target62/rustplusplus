import '@testing-library/jest-dom/vitest';
import { cleanup } from '@testing-library/react';
import { afterEach, vi } from 'vitest';
import type * as Thumbnails from '../lib/thumbnails';

// jsdom has no media pipeline: model play/pause by flipping `paused` and firing the events the
// real element would fire, so player state flows through the same handlers as in the WebView.
Object.defineProperty(HTMLMediaElement.prototype, 'play', {
  configurable: true,
  value: function play(this: HTMLMediaElement) {
    Object.defineProperty(this, 'paused', { configurable: true, value: false });
    this.dispatchEvent(new Event('play'));
    return Promise.resolve();
  },
});
Object.defineProperty(HTMLMediaElement.prototype, 'pause', {
  configurable: true,
  value: function pause(this: HTMLMediaElement) {
    Object.defineProperty(this, 'paused', { configurable: true, value: true });
    this.dispatchEvent(new Event('pause'));
  },
});

// jsdom lacks pointer capture.
for (const name of ['setPointerCapture', 'releasePointerCapture'] as const) {
  if (!(name in Element.prototype)) {
    Object.defineProperty(Element.prototype, name, { configurable: true, value: () => undefined });
  }
}

// Thumbnail generation needs real video decoding; component tests render the placeholder.
vi.mock('../lib/thumbnails', async (importOriginal) => ({
  ...(await importOriginal<typeof Thumbnails>()),
  useThumbnail: () => null,
  getThumbnail: () => Promise.resolve(null),
}));

afterEach(() => {
  cleanup();
  window.location.hash = '';
});
