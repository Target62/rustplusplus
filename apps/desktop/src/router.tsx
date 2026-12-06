/**
 * Tiny hash router (no dependency). Hash URLs work identically under Tauri's custom protocol
 * and the Vite dev server, and keep deep links (e.g. tray → clip) trivial.
 */
import { useSyncExternalStore, type AnchorHTMLAttributes, type MouseEvent } from 'react';

export type Route =
  | { name: 'home' }
  | { name: 'clips' }
  | { name: 'clip'; id: string }
  | { name: 'tournament' }
  | { name: 'uploads' }
  | { name: 'settings'; section: string | null };

export function parseRoute(hash: string): Route {
  const path = hash.replace(/^#/, '') || '/';
  const parts = path.split('/').filter(Boolean).map(decodeURIComponent);
  switch (parts[0]) {
    case undefined:
      return { name: 'home' };
    case 'clips':
      return parts[1] ? { name: 'clip', id: parts[1] } : { name: 'clips' };
    case 'tournament':
      return { name: 'tournament' };
    case 'uploads':
      return { name: 'uploads' };
    case 'settings':
      return { name: 'settings', section: parts[1] ?? null };
    default:
      return { name: 'home' };
  }
}

export function routePath(route: Route): string {
  switch (route.name) {
    case 'home':
      return '/';
    case 'clips':
      return '/clips';
    case 'clip':
      return `/clips/${encodeURIComponent(route.id)}`;
    case 'tournament':
      return '/tournament';
    case 'uploads':
      return '/uploads';
    case 'settings':
      return route.section ? `/settings/${route.section}` : '/settings';
  }
}

function subscribe(cb: () => void) {
  window.addEventListener('hashchange', cb);
  return () => window.removeEventListener('hashchange', cb);
}

const getHash = () => window.location.hash;

export function useRoute(): Route {
  const hash = useSyncExternalStore(subscribe, getHash, () => '');
  return parseRoute(hash);
}

export function navigate(path: string): void {
  if (window.location.hash !== `#${path}`) window.location.hash = path;
}

export function back(fallback: string): void {
  if (window.history.length > 1) window.history.back();
  else navigate(fallback);
}

interface LinkProps extends AnchorHTMLAttributes<HTMLAnchorElement> {
  to: string;
}

export function Link({ to, onClick, ...rest }: LinkProps) {
  return (
    <a
      href={`#${to}`}
      onClick={(e: MouseEvent<HTMLAnchorElement>) => {
        onClick?.(e);
      }}
      {...rest}
    />
  );
}
