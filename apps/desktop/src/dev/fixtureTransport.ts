/**
 * DEV ONLY — browser fixture adapter.
 *
 * Reachable only from `createTransport()` when `import.meta.env.DEV` and not inside Tauri, so it
 * is tree-shaken from production builds (verified by scripts/check-prod-bundle.mjs). Data comes
 * from the JSON fixtures that the Rust contract types serialize (`pnpm fixtures`); the UI shows
 * a "DEV FIXTURES" badge while this adapter is active.
 *
 * Scenarios (`?scenario=`): `live` (default: recorder buffering, signed in, live match),
 * `signed_out` (recorder buffering, not signed in: exercises the device-code sign-in flow),
 * `disconnected` (what the real app shows today: recorder offline, sign-in not integrated),
 * `empty` (disconnected + empty library), `crashed` (live, but the recorder is restarting after
 * a crash). `?first_run=1` shows the first-run privacy step.
 *
 * `?game_audio=system_loopback|unavailable|unknown`: overrides `recorder.game_audio_mode` while
 * the recorder is connected (SEC-301 notices).
 *
 * `?legacy_upload=1`: the paused fixture upload was queued by an older build that did not record
 * the account (`owner_unknown`, SEC-315); it resumes only through `adopt_upload`.
 *
 * `?device_auth=`: how the simulated browser sign-in ends. Default `approve` (after 4 s, for
 * manual dev use); `manual` never ends on its own (tests emit the outcome with
 * {@link FixtureTransport.emit}); `deny_now` reports `denied` before `sign_in` even resolves (the
 * fastest outcome the core can produce).
 *
 * `?ram_gb=<n>|unknown`: overrides `get_app_info().total_memory_bytes` (T77-11 memory-limit
 * warning): `n` GiB, or `null` for an OS that does not report it.
 */
import {
  CommandError,
  type ArgsOf,
  type CommandName,
  type EventMap,
  type EventName,
  type ResultOf,
  type Transport,
} from '../lib/api';
import type {
  AppInfo,
  AppSettings,
  AppStatus,
  AudioDeviceInfo,
  ClipList,
  ClipMetadata,
  DeviceAuthStart,
  EncoderInfo,
  ExportResult,
  FeedItem,
  FirstRunState,
  Highlight,
  Me,
  RecorderHealth,
  UnixMillis,
  UploadDetail,
} from '../lib/contracts';
import { validateSettings } from '../lib/settingsValidation';
import { applyClipQuery } from './clipQuery';
import appInfoJson from '../lib/__fixtures__/app_info.json';
import audioDevicesJson from '../lib/__fixtures__/audio_devices.json';
import clipListJson from '../lib/__fixtures__/clip_list.json';
import deviceAuthJson from '../lib/__fixtures__/device_auth_start.json';
import encodersJson from '../lib/__fixtures__/encoders.json';
import exportResultJson from '../lib/__fixtures__/export_result.json';
import feedJson from '../lib/__fixtures__/feed_items.json';
import highlightJson from '../lib/__fixtures__/highlight.json';
import meJson from '../lib/__fixtures__/me.json';
import recorderHealthJson from '../lib/__fixtures__/recorder_health.json';
import settingsJson from '../lib/__fixtures__/app_settings.default.json';
import statusDisconnectedJson from '../lib/__fixtures__/app_status.disconnected.json';
import statusLiveJson from '../lib/__fixtures__/app_status.live.json';
import uploadDetailsJson from '../lib/__fixtures__/upload_details.json';
import sampleVideoUrl from './assets/dev-fixture-clip.webm?url';

/** Fixture JSON is validated against the contracts by contracts.test.ts. */
// eslint-disable-next-line @typescript-eslint/no-unnecessary-type-parameters -- typed JSON cast helper
function fixture<T>(json: unknown): T {
  return structuredClone(json) as T;
}

export type Scenario = 'live' | 'signed_out' | 'disconnected' | 'empty' | 'crashed';

/** The fixture transport plus a way for tests to push core events. */
export interface FixtureTransport extends Transport {
  emit<E extends EventName>(event: E, payload: EventMap[E]): void;
}

/** Mirrors the core: these reasons are never retried (`uploads.rs`, `is_permanent_reason`). */
const PERMANENT = /\(reason: (quarantined|not_mp4)\)$/;

/** How far fixture timestamps move so the newest clip was made a minute ago. */
function fixtureShift(clips: ClipMetadata[], now: number): number {
  return now - 60_000 - Math.max(...clips.map((c) => c.created_at));
}

/** Shift fixture timestamps so "3 minutes ago" stays true whenever the dev server runs. */
function rebaseClips(clips: ClipMetadata[], now: number): ClipMetadata[] {
  const shift = fixtureShift(clips, now);
  return clips.map((c) => ({
    ...c,
    created_at: c.created_at + shift,
    highlight: c.highlight
      ? {
          ...c.highlight,
          peak_ms: c.highlight.peak_ms + shift,
          window: {
            start_ms: c.highlight.window.start_ms + shift,
            end_ms: c.highlight.window.end_ms + shift,
          },
        }
      : null,
    upload:
      c.upload.type === 'uploaded'
        ? { type: 'uploaded', uploaded_at: c.upload.uploaded_at + shift }
        : c.upload,
  }));
}

export function createFixtureTransport(params: URLSearchParams): FixtureTransport {
  const raw = params.get('scenario');
  const scenario: Scenario =
    raw === 'disconnected' || raw === 'empty' || raw === 'signed_out' || raw === 'crashed'
      ? raw
      : 'live';
  const now = Date.now();
  const connected = scenario === 'live' || scenario === 'signed_out';
  const healthFixtures = fixture<RecorderHealth[]>(recorderHealthJson);
  const recorderHealth: RecorderHealth | undefined =
    scenario === 'crashed' ? healthFixtures[1] : connected ? healthFixtures[0] : healthFixtures[2];
  let firstRun: FirstRunState = { privacy_acknowledged: params.get('first_run') !== '1' };

  let status: AppStatus = fixture(
    connected || scenario === 'crashed' ? statusLiveJson : statusDisconnectedJson,
  );
  if (scenario === 'crashed') {
    status = { ...fixture<AppStatus>(statusDisconnectedJson), signed_in: true };
  }
  if (scenario === 'signed_out') {
    status = {
      ...status,
      signed_in: false,
      realtime_connected: false,
      live_match: null,
      uploads_active: 0,
      uploads_queued: 0,
    };
  }
  if (status.live_match) status.live_match.started_at = now - 52 * 60_000;
  const gameAudio = params.get('game_audio');
  if (
    status.recorder_connected &&
    (gameAudio === 'system_loopback' || gameAudio === 'unavailable' || gameAudio === 'unknown')
  ) {
    status = { ...status, recorder: { ...status.recorder, game_audio_mode: gameAudio } };
  }
  let settings: AppSettings = fixture(settingsJson);
  const fixtureClips = fixture<ClipList>(clipListJson).items;
  let clips: ClipMetadata[] = scenario === 'empty' ? [] : rebaseClips(fixtureClips, now);
  // Upload detail times move with the clips ("next try in 4 minutes" stays true).
  const detailShift = fixtureShift(fixtureClips, now);
  const shiftAt = (at: UnixMillis | null) => (at === null ? null : at + detailShift);
  const me: Me = fixture(meJson);
  const deviceAuth = params.get('device_auth') ?? 'approve';
  // `?delete_reauth=1`: the first `delete_account` answers `reauth_required` (SEC-204).
  let deleteNeedsReauth = params.get('delete_reauth') === '1';
  const ramGb = params.get('ram_gb');
  const details = new Map<string, UploadDetail>(
    fixture<UploadDetail[]>(uploadDetailsJson)
      .filter((d) => clips.some((c) => c.id === d.clip_id))
      .map((d) => [
        d.clip_id,
        {
          ...d,
          retry_after_at: shiftAt(d.retry_after_at),
          next_retry_at: shiftAt(d.next_retry_at),
        },
      ]),
  );
  // SEC-315: the paused fixture upload, as an older build left it (no account on record).
  if (params.get('legacy_upload') === '1') {
    const paused = clips.find((c) => c.upload.type === 'paused');
    if (paused) {
      details.set(paused.id, {
        clip_id: paused.id,
        waiting_for_capacity: false,
        reason: 'owner_unknown',
        http_status: null,
        retryable: false,
        retry_after_at: null,
        next_retry_at: null,
        limit_bytes: null,
        tier: null,
      });
    }
  }
  const listeners = new Map<EventName, Set<(payload: never) => void>>();

  const emit = <E extends EventName>(event: E, payload: EventMap[E]) => {
    for (const l of listeners.get(event) ?? []) (l as (p: EventMap[E]) => void)(payload);
  };
  const setStatus = (patch: Partial<AppStatus>) => {
    status = { ...status, ...patch };
    emit('app://status', status);
  };
  const fail = (code: CommandError['code'], message: string): never => {
    throw new CommandError({ code, message });
  };
  const findClip = (id: string) =>
    clips.find((c) => c.id === id) ?? fail('not_found', 'Clip was not found.');
  const replaceClip = (next: ClipMetadata) => {
    clips = clips.map((c) => (c.id === next.id ? next : c));
    return next;
  };
  const requireRecorder = () => {
    if (!status.recorder_connected) {
      fail(
        'recorder_unavailable',
        'The recorder is not running. Recording controls become available once the csl-recorder process is connected.',
      );
    }
  };

  const uploadTimers = new Map<string, ReturnType<typeof setInterval>>();
  const simulateUpload = (clip: ClipMetadata) => {
    const total = clip.size_bytes;
    let sent = clip.upload.type === 'uploading' ? clip.upload.bytes_sent : 0;
    const timer = setInterval(() => {
      sent = Math.min(total, sent + 3_600_000);
      const current = findClip(clip.id);
      if (sent >= total) {
        clearInterval(timer);
        uploadTimers.delete(clip.id);
        replaceClip({ ...current, upload: { type: 'uploaded', uploaded_at: Date.now() } });
      } else {
        replaceClip({
          ...current,
          upload: { type: 'uploading', bytes_sent: sent, bytes_total: total },
        });
      }
      emit('app://upload-progress', {
        clip_id: clip.id,
        bytes_sent: sent,
        bytes_total: total,
        bytes_per_sec: 7_200_000,
      });
    }, 500);
    uploadTimers.set(clip.id, timer);
  };
  const stopUpload = (id: string) => {
    const t = uploadTimers.get(id);
    if (t) clearInterval(t);
    uploadTimers.delete(id);
  };
  const clearDetail = (id: string) => {
    if (!details.delete(id)) return;
    emit('app://upload-detail', {
      clip_id: id,
      waiting_for_capacity: false,
      reason: null,
      http_status: null,
      retryable: false,
      retry_after_at: null,
      next_retry_at: null,
      limit_bytes: null,
      tier: null,
    });
  };

  const handlers: { [C in CommandName]: (args: ArgsOf<C>) => ResultOf<C> } = {
    get_status: () => status,
    get_settings: () => settings,
    save_settings: ({ settings: next }) => {
      const errors = validateSettings(next);
      const fields = Object.entries(errors).map(([field, message]) => ({ field, message }));
      if (fields.length > 0) {
        throw new CommandError({
          code: 'validation_failed',
          message: 'Some values are invalid.',
          fields,
        });
      }
      settings = structuredClone(next);
      return settings;
    },
    list_clips: ({ query }) => applyClipQuery(clips, query),
    get_clip: ({ id }) => findClip(id),
    update_clip: ({ id, title, favorite, tags }) => {
      const c = findClip(id);
      const t = title?.trim();
      if (t !== undefined && t === '') {
        throw new CommandError({
          code: 'validation_failed',
          message: 'Some values are invalid.',
          fields: [{ field: 'clip', message: 'Title cannot be empty.' }],
        });
      }
      return replaceClip({
        ...c,
        title: t ?? c.title,
        favorite: favorite ?? c.favorite,
        tags: tags ? [...new Set(tags.map((x) => x.trim().toLowerCase()).filter(Boolean))] : c.tags,
      });
    },
    delete_clip: ({ id }) => {
      findClip(id);
      stopUpload(id);
      clips = clips.filter((c) => c.id !== id);
      return null;
    },
    reveal_clip: ({ id }) => {
      findClip(id);
      emit('app://notification', {
        level: 'info',
        title: 'Reveal in Explorer',
        body: 'Dev fixtures: the desktop app would open Explorer here.',
      });
      return null;
    },
    save_clip_now: ({ seconds }) => {
      requireRecorder();
      if (status.recorder.state !== 'buffering') {
        fail('recorder_unavailable', 'The replay buffer is not recording.');
      }
      const id = crypto.randomUUID();
      const secs = seconds ?? settings.clips.manual_clip_seconds;
      setTimeout(() => {
        const template = clips[0];
        if (!template) return;
        const clip: ClipMetadata = {
          ...template,
          id,
          title: 'Manual clip',
          created_at: Date.now(),
          duration_ms: secs * 1000,
          highlight: null,
          favorite: false,
          tags: [],
          upload: { type: 'not_uploaded' },
        };
        clips = [clip, ...clips];
        emit('app://clip-saved', { clip });
      }, 700);
      return id;
    },
    start_buffer: () => {
      requireRecorder();
      setStatus({ recorder: { ...status.recorder, state: 'buffering' } });
      return null;
    },
    stop_buffer: () => {
      requireRecorder();
      setStatus({
        recorder: { ...status.recorder, state: 'idle', buffered_ms: 0, buffered_bytes: 0 },
      });
      return null;
    },
    upload_clip: ({ id }) => {
      const c = findClip(id);
      if (c.upload.type === 'failed' && PERMANENT.test(c.upload.error)) {
        fail('validation_failed', 'CSL Capture cloud will not accept this clip again.');
      }
      if (!status.signed_in) fail('not_signed_in', 'Sign in to upload clips.');
      // SEC-315: like the core, Resume never adopts an upload whose account is unknown.
      if (details.get(id)?.reason === 'owner_unknown') {
        fail(
          'validation_failed',
          'This upload was queued before accounts were tracked. Open Uploads and confirm which ' +
            'account it goes to, or cancel it.',
        );
      }
      if (details.get(id)?.reason === 'other_account') {
        fail('validation_failed', 'This upload was queued while another account was signed in.');
      }
      clearDetail(id);
      replaceClip({ ...c, upload: { type: 'queued' } });
      simulateUpload(c);
      return null;
    },
    adopt_upload: ({ id, user_id }) => {
      const c = findClip(id);
      if (!status.signed_in) fail('not_signed_in', 'Sign in to upload clips.');
      if (user_id !== me.user_id) {
        fail(
          'validation_failed',
          'The signed-in account changed, so this upload was not sent. Check the account and ' +
            'confirm again.',
        );
      }
      if (details.get(id)?.reason === 'other_account') {
        fail('validation_failed', 'This upload was queued while another account was signed in.');
      }
      if (c.upload.type !== 'paused' && c.upload.type !== 'failed') {
        fail('not_found', 'The queued upload was not found.');
      }
      clearDetail(id);
      replaceClip({ ...c, upload: { type: 'queued' } });
      simulateUpload(c);
      return null;
    },
    cancel_upload: ({ id }) => {
      stopUpload(id);
      clearDetail(id);
      replaceClip({ ...findClip(id), upload: { type: 'not_uploaded' } });
      emit('app://upload-progress', {
        clip_id: id,
        bytes_sent: 0,
        bytes_total: 0,
        bytes_per_sec: 0,
      });
      return null;
    },
    get_upload_details: () => [...details.values()],
    pause_upload: ({ id }) => {
      stopUpload(id);
      replaceClip({ ...findClip(id), upload: { type: 'paused' } });
      emit('app://upload-progress', {
        clip_id: id,
        bytes_sent: 0,
        bytes_total: 0,
        bytes_per_sec: 0,
      });
      return null;
    },
    sign_in: () => {
      if (!connected)
        fail('not_integrated', 'CSL Capture sign-in is not connected in this build yet.');
      const start = fixture<DeviceAuthStart>(deviceAuthJson);
      // The core emits `pending`, then the outcome once the browser sign-in finishes.
      if (deviceAuth === 'deny_now') {
        emit('app://auth', { state: 'pending', user_code: start.user_code });
        emit('app://auth', { state: 'denied' });
        return start;
      }
      setTimeout(() => {
        emit('app://auth', { state: 'pending', user_code: start.user_code });
      }, 0);
      if (deviceAuth === 'approve') {
        setTimeout(() => {
          setStatus({ signed_in: true });
          emit('app://auth', { state: 'complete' });
        }, 4000);
      }
      return start;
    },
    sign_out: () => {
      setStatus({ signed_in: false, realtime_connected: false, live_match: null });
      return null;
    },
    get_me: () => (status.signed_in ? me : null),
    list_audio_devices: () => {
      if (!connected)
        fail('not_integrated', 'Audio device discovery is not connected in this build yet.');
      return fixture<AudioDeviceInfo[]>(audioDevicesJson);
    },
    list_encoders: () => {
      requireRecorder();
      return fixture<EncoderInfo[]>(encodersJson);
    },
    get_app_info: () => {
      const info = fixture<AppInfo>(appInfoJson);
      if (ramGb === null) return info;
      const total = ramGb === 'unknown' ? null : Number(ramGb) * 1024 ** 3;
      return { ...info, total_memory_bytes: total };
    },
    get_recorder_health: () =>
      recorderHealth ?? fail('internal', 'Dev fixtures: no recorder health sample.'),
    set_clip_thumbnail: ({ thumbnail }) => {
      findClip(thumbnail.id);
      return null;
    },
    export_account_data: () => {
      if (!status.signed_in) fail('not_signed_in', 'Sign in to export your data.');
      return fixture<ExportResult>(exportResultJson);
    },
    delete_account: () => {
      if (!status.signed_in) fail('not_signed_in', 'Sign in to delete your account.');
      if (deleteNeedsReauth) {
        deleteNeedsReauth = false;
        fail('reauth_required', 'For your security, log in with Steam again to confirm it is you.');
      }
      setStatus({ signed_in: false, realtime_connected: false, live_match: null });
      return null;
    },
    get_first_run: () => firstRun,
    complete_first_run: () => {
      firstRun = { privacy_acknowledged: true };
      return firstRun;
    },
    open_folder: ({ kind }) => {
      emit('app://notification', {
        level: 'info',
        title: 'Open folder',
        body: `Dev fixtures: the desktop app would open the ${kind} folder here.`,
      });
      return null;
    },
  };

  let feedSent = false;
  const sendInitialFeed = () => {
    if (feedSent || !status.live_match) return;
    feedSent = true;
    setTimeout(() => {
      const items = fixture<FeedItem[]>(feedJson);
      const offset = now - Math.max(...items.map((i) => i.occurred_at));
      for (const item of [...items].reverse()) {
        emit('app://feed', { ...item, occurred_at: item.occurred_at + offset });
      }
      const h = fixture<Highlight>(highlightJson);
      emit('app://highlight', { ...h, peak_ms: now - 25_000 });
    }, 0);
  };

  // One progress sample for the in-flight upload so speed/ETA render without a running timer.
  let progressSent = false;
  const sendInitialProgress = () => {
    if (progressSent || !connected) return;
    progressSent = true;
    setTimeout(() => {
      for (const c of clips) {
        if (c.upload.type !== 'uploading') continue;
        emit('app://upload-progress', {
          clip_id: c.id,
          bytes_sent: c.upload.bytes_sent,
          bytes_total: c.upload.bytes_total,
          bytes_per_sec: 6_400_000,
        });
      }
    }, 0);
  };

  return {
    kind: 'fixtures',
    emit,
    invoke<C extends CommandName>(cmd: C, args: ArgsOf<C>): Promise<ResultOf<C>> {
      return new Promise((resolve, reject) => {
        // A short, realistic IPC delay so loading states are exercised.
        setTimeout(() => {
          try {
            resolve(structuredClone(handlers[cmd](args)));
          } catch (err) {
            reject(err instanceof Error ? err : new Error(String(err)));
          }
        }, 40);
      });
    },
    listen(event, handler) {
      const set = listeners.get(event) ?? new Set();
      set.add(handler);
      listeners.set(event, set);
      if (event === 'app://highlight') sendInitialFeed();
      if (event === 'app://upload-progress') sendInitialProgress();
      return Promise.resolve(() => set.delete(handler as (payload: never) => void));
    },
    assetUrl: () => sampleVideoUrl,
    window: {
      minimize: () => Promise.resolve(),
      toggleMaximize: () => Promise.resolve(),
      hide: () => Promise.resolve(),
      // A browser tab has no native window state; document visibility covers it (motion.ts).
      watchShown: () => Promise.resolve(() => undefined),
    },
  };
}
