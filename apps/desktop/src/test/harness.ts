/** Test harness: fresh fixture transport + reset global stores for each test. */
import {
  createFixtureTransport,
  type FixtureTransport,
  type Scenario,
} from '../dev/fixtureTransport';
import { setTransport, type EventMap, type EventName } from '../lib/api';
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
  active = createFixtureTransport(new URLSearchParams({ scenario, ...extra }));
  setTransport(active);
  return connectApp();
}

let active: FixtureTransport | null = null;

/** Push an event as the core would (`app://…`), through the fixture transport's listeners. */
export function emitEvent<E extends EventName>(event: E, payload: EventMap[E]): void {
  if (!active) throw new Error('setupApp() first');
  active.emit(event, payload);
}
