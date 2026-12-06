import { useSyncExternalStore } from 'react';
import { isApiError } from './errors';

/**
 * Feature detection for endpoints added after older backends were deployed (F-09a).
 * A 405 / an unrouted 404 (see `ApiRequestError.isUnsupported`) marks the feature unsupported for
 * the rest of the session so the UI can explain it instead of repeatedly failing.
 */
export type Feature = 'clip_by_id' | 'collection_edit' | 'collection_reorder' | 'collection_remove';

const unsupported = new Set<Feature>();
const listeners = new Set<() => void>();
let version = 0;

function emit() {
  version += 1;
  listeners.forEach((l) => {
    l();
  });
}

/** Records `feature` as unsupported when `e` says so. Returns true when it did. */
export function noteUnsupported(feature: Feature, e: unknown): boolean {
  if (isApiError(e) && e.isUnsupported) {
    if (!unsupported.has(feature)) {
      unsupported.add(feature);
      emit();
    }
    return true;
  }
  return false;
}

export function isUnsupported(feature: Feature): boolean {
  return unsupported.has(feature);
}

/** Test helper. */
export function resetCapabilities(): void {
  unsupported.clear();
  emit();
}

export function useUnsupported(feature: Feature): boolean {
  useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => {
        listeners.delete(l);
      };
    },
    () => version,
  );
  return unsupported.has(feature);
}
