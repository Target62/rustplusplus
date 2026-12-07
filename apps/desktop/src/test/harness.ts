/** Test harness: fresh fixture transport + reset global stores for each test. */
import { createFixtureTransport, type Scenario } from '../dev/fixtureTransport';
import { setTransport } from '../lib/api';
import {
  authEventStore,
  connectApp,
  feedStore,
  libraryVersion,
  meStore,
  recorderHealthStore,
  settingsStore,
  statusStore,
  toastStore,
  uploadDetailStore,
  uploadProgressStore,
} from '../state/app';
import { clearClipCache } from '../state/useClips';

export async function setupApp(
  scenario: Scenario = 'live',
  extra: Record<string, string> = {},
): Promise<() => void> {
  statusStore.set(null);
  settingsStore.set(null);
  meStore.set({ loaded: false, me: null });
  libraryVersion.set(0);
  uploadProgressStore.set({});
  uploadDetailStore.set({});
  feedStore.set([]);
  toastStore.set([]);
  recorderHealthStore.set(null);
  authEventStore.set(null);
  clearClipCache();
  setTransport(createFixtureTransport(new URLSearchParams({ scenario, ...extra })));
  return connectApp();
}
