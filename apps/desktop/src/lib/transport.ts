import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { CommandError, type ArgsOf, type CommandName, type ResultOf, type Transport } from './api';

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
  }
}

export function isTauri(): boolean {
  return typeof window !== 'undefined' && window.__TAURI_INTERNALS__ !== undefined;
}

export function createTauriTransport(): Transport {
  const win = getCurrentWindow();
  return {
    kind: 'tauri',
    invoke<C extends CommandName>(cmd: C, args: ArgsOf<C>): Promise<ResultOf<C>> {
      return invoke<ResultOf<C>>(cmd, (args ?? {}) as Record<string, unknown>).catch(
        (err: unknown) => {
          throw CommandError.from(err);
        },
      );
    },
    listen: (event, handler) => listen(event, (e) => handler(e.payload as never)),
    assetUrl: (path) => convertFileSrc(path),
    window: {
      minimize: () => win.minimize(),
      toggleMaximize: () => win.toggleMaximize(),
      hide: () => win.hide(),
      watchShown: async (onChange) => {
        let settle: ReturnType<typeof setTimeout> | undefined;
        const check = () =>
          Promise.all([win.isVisible(), win.isMinimized()]).then(
            ([visible, minimized]) => onChange(visible && !minimized),
            () => undefined,
          );
        // Event driven, never polled: resize covers minimise/restore; focus covers show from the
        // tray and hide (re-checked once shortly after a blur, when a hide may still be pending).
        const offResize = await win.onResized(() => void check());
        const offFocus = await win.onFocusChanged(({ payload: focused }) => {
          void check();
          clearTimeout(settle);
          if (!focused) settle = setTimeout(() => void check(), 300);
        });
        void check();
        return () => {
          clearTimeout(settle);
          offResize();
          offFocus();
        };
      },
    },
  };
}

/**
 * Production bundle opened outside the desktop shell: nothing can work, and we say so instead
 * of pretending. Every command rejects with `not_integrated`.
 */
export function createUnavailableTransport(): Transport {
  const reject = () =>
    Promise.reject(
      new CommandError({
        code: 'not_integrated',
        message: 'CSL Capture must be opened from the desktop app.',
      }),
    );
  return {
    kind: 'unavailable',
    invoke: reject,
    listen: () => Promise.resolve(() => undefined),
    assetUrl: () => '',
    window: {
      minimize: () => Promise.resolve(),
      toggleMaximize: () => Promise.resolve(),
      hide: () => Promise.resolve(),
      watchShown: () => Promise.resolve(() => undefined),
    },
  };
}

/**
 * Picks the transport. The dev fixture adapter is only reachable when running the Vite dev
 * server outside Tauri; in production builds `import.meta.env.DEV` is the literal `false`, the
 * branch is removed and the fixture chunk is never emitted (checked by
 * `scripts/check-prod-bundle.mjs`).
 */
export async function createTransport(): Promise<Transport> {
  if (isTauri()) return createTauriTransport();
  if (import.meta.env.DEV && !isTauri()) {
    const { createFixtureTransport } = await import('../dev/fixtureTransport');
    return createFixtureTransport(new URLSearchParams(window.location.search));
  }
  return createUnavailableTransport();
}
