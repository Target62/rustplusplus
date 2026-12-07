/**
 * Contract drift guard. The JSON fixtures in `__fixtures__/` are written by the Rust contract
 * types (`cargo run --example gen_fixtures`; `tests/fixtures_up_to_date.rs` fails when they are
 * stale). Here every fixture is validated against a strict schema whose TypeScript type must be
 * identical to the hand-mirrored type in `contracts.ts`, so a serde rename, a new field or a new
 * enum variant on either side fails CI. The schemas live in `src/test/contractSchemas.ts`;
 * `goldenContracts.node.test.ts` validates the repository's golden fixtures against them too.
 */
import { describe, expect, it } from 'vitest';
import appInfo from './__fixtures__/app_info.json';
import appSettings from './__fixtures__/app_settings.default.json';
import authEvents from './__fixtures__/auth_events.json';
import statusDisconnected from './__fixtures__/app_status.disconnected.json';
import statusLive from './__fixtures__/app_status.live.json';
import audioDevices from './__fixtures__/audio_devices.json';
import clipList from './__fixtures__/clip_list.json';
import clipQuery from './__fixtures__/clip_query.json';
import clipSaved from './__fixtures__/clip_saved_notice.json';
import commandErrors from './__fixtures__/command_errors.json';
import deviceAuth from './__fixtures__/device_auth_start.json';
import encoders from './__fixtures__/encoders.json';
import exportResult from './__fixtures__/export_result.json';
import feedItems from './__fixtures__/feed_items.json';
import firstRun from './__fixtures__/first_run.json';
import highlight from './__fixtures__/highlight.json';
import liveMatch from './__fixtures__/live_match.json';
import me from './__fixtures__/me.json';
import notices from './__fixtures__/notices.json';
import recorderHealth from './__fixtures__/recorder_health.json';
import uploadProgress from './__fixtures__/upload_progress.json';
import uploadDetails from './__fixtures__/upload_details.json';
import type * as C from './contracts';
import type {
  apiErrorS,
  audioSettingsS,
  audioTrackS,
  captureTargetS,
  clientMessageS,
  clipConflictS,
  clipMetadata,
  clipSettingsS,
  cslAccountS,
  deleteClipRequestS,
  deviceTokenResponseS,
  fieldErrorS,
  healthS,
  highlightKind,
  highlightSource,
  hotkeySettingsS,
  matchContextS,
  pageQueryS,
  rateControlS,
  registerClipRequestS,
  replaySettingsS,
  resolutionS,
  serverMessageS,
  timeWindow,
  tokenPairS,
  updateClipRequestS,
  uploadSettingsS,
  videoSettingsS,
  videoInfoS,
  apiErrorCode,
  audioSource,
  goodbyeReason,
  audioSourceStatusS,
  gameAudioMode,
  latencyHistogramS,
  recorderState,
  recorderStatusS,
} from '../test/contractSchemas';
import {
  appInfoS,
  appSettingsS,
  appStatus,
  audioDeviceS,
  authEventS,
  clipListS,
  clipQueryS,
  clipSavedS,
  commandErrorS,
  deviceAuthS,
  encoderS,
  exportResultS,
  feedItemS,
  firstRunS,
  highlightS,
  liveMatchS,
  meS,
  noticeS,
  recorderHealthS,
  uploadDetailS,
  uploadProgressS,
  uploadStatus,
} from '../test/contractSchemas';
import { arr, int, obj, opt, str, lit, type Infer, type Same } from '../test/schema';

// ---------------------------------------------------------------- compile-time: schema ≡ contract

const typeChecks: [
  Same<Infer<typeof highlightKind>, C.HighlightKind>,
  Same<Infer<typeof highlightS>, C.Highlight>,
  Same<Infer<typeof uploadStatus>, C.UploadStatus>,
  Same<Infer<typeof clipMetadata>, C.ClipMetadata>,
  Same<Infer<typeof liveMatchS>, C.LiveMatch>,
  Same<Infer<typeof appStatus>, C.AppStatus>,
  Same<Infer<typeof appSettingsS>, C.AppSettings>,
  Same<Infer<typeof meS>, C.Me>,
  Same<Infer<typeof clipQueryS>, C.ClipQuery>,
  Same<Infer<typeof clipListS>, C.ClipList>,
  Same<Infer<typeof clipSavedS>, C.ClipSavedNotice>,
  Same<Infer<typeof uploadProgressS>, C.UploadProgress>,
  Same<Infer<typeof noticeS>, C.Notice>,
  Same<Infer<typeof deviceAuthS>, C.DeviceAuthStart>,
  Same<Infer<typeof commandErrorS>, C.CommandErrorBody>,
  Same<Infer<typeof audioDeviceS>, C.AudioDeviceInfo>,
  Same<Infer<typeof encoderS>, C.EncoderInfo>,
  Same<Infer<typeof appInfoS>, C.AppInfo>,
  Same<Infer<typeof feedItemS>, C.FeedItem>,
  Same<Infer<typeof recorderHealthS>, C.RecorderHealth>,
  Same<Infer<typeof authEventS>, C.AuthEvent>,
  Same<Infer<typeof firstRunS>, C.FirstRunState>,
  Same<Infer<typeof exportResultS>, C.ExportResult>,
  Same<Infer<typeof uploadDetailS>, C.UploadDetail>,
  Same<Infer<typeof serverMessageS>, C.ServerMessage>,
  Same<Infer<typeof clientMessageS>, C.ClientMessage>,
  Same<Infer<typeof goodbyeReason>, C.GoodbyeReason>,
  Same<Infer<typeof apiErrorCode>, C.ApiErrorCode>,
  Same<Infer<typeof apiErrorS>, C.ApiError>,
  Same<Infer<typeof clipConflictS>, C.ClipConflict>,
  Same<Infer<typeof tokenPairS>, C.TokenPair>,
  Same<Infer<typeof deviceTokenResponseS>, C.DeviceTokenResponse>,
  Same<Infer<typeof pageQueryS>, C.PageQuery>,
  Same<Infer<typeof healthS>, C.Health>,
  Same<Infer<typeof cslAccountS>, C.CslAccountLink>,
  Same<Infer<typeof registerClipRequestS>, C.RegisterClipRequest>,
  Same<Infer<typeof updateClipRequestS>, C.UpdateClipRequest>,
  Same<Infer<typeof deleteClipRequestS>, C.DeleteClipRequest>,
  Same<Infer<typeof fieldErrorS>, C.FieldError>,
  Same<Infer<typeof videoInfoS>, C.VideoInfo>,
  Same<Infer<typeof audioTrackS>, C.AudioTrackInfo>,
  Same<Infer<typeof matchContextS>, C.MatchContext>,
  Same<Infer<typeof timeWindow>, C.TimeWindow>,
  Same<Infer<typeof highlightSource>, C.HighlightSource>,
  Same<Infer<typeof videoSettingsS>, C.VideoSettings>,
  Same<Infer<typeof recorderStatusS>, C.RecorderStatus>,
  Same<Infer<typeof recorderState>, C.RecorderState>,
  Same<Infer<typeof gameAudioMode>, C.GameAudioMode>,
  Same<Infer<typeof audioSourceStatusS>, C.AudioSourceStatus>,
  Same<Infer<typeof latencyHistogramS>, C.LatencyHistogram>,
  Same<Infer<typeof audioSettingsS>, C.AudioSettings>,
  Same<Infer<typeof audioSource>, C.AudioSourceSettings>,
  Same<Infer<typeof replaySettingsS>, C.ReplaySettings>,
  Same<Infer<typeof clipSettingsS>, C.ClipSettings>,
  Same<Infer<typeof uploadSettingsS>, C.UploadSettings>,
  Same<Infer<typeof hotkeySettingsS>, C.HotkeySettings>,
  Same<Infer<typeof resolutionS>, C.Resolution>,
  Same<Infer<typeof rateControlS>, C.RateControl>,
  Same<Infer<typeof captureTargetS>, C.CaptureTarget>,
] = [
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
  true,
];

// The comparison is not vacuous: a wrong field type, a missing key or an optional/required
// mismatch all make `Same` false.
const wrongField = obj({ a: str });
const missingKey = obj({ a: str });
const optionalMismatch = obj({ a: opt(str) });
const negativeChecks: [
  Same<Infer<typeof wrongField>, { a: number }>,
  Same<Infer<typeof missingKey>, { a: string; b: string }>,
  Same<Infer<typeof optionalMismatch>, { a: string }>,
] = [false, false, false];

// ---------------------------------------------------------------- run-time: fixtures match

const FIXTURES: [string, unknown, { validate: (v: unknown, p: string) => string[] }][] = [
  ['app_info', appInfo, appInfoS],
  ['app_settings.default', appSettings, appSettingsS],
  ['auth_events', authEvents, arr(authEventS)],
  ['app_status.disconnected', statusDisconnected, appStatus],
  ['app_status.live', statusLive, appStatus],
  ['audio_devices', audioDevices, arr(audioDeviceS)],
  ['clip_list', clipList, clipListS],
  ['clip_query', clipQuery, clipQueryS],
  ['clip_saved_notice', clipSaved, clipSavedS],
  ['command_errors', commandErrors, arr(commandErrorS)],
  ['device_auth_start', deviceAuth, deviceAuthS],
  ['encoders', encoders, arr(encoderS)],
  ['export_result', exportResult, exportResultS],
  ['feed_items', feedItems, arr(feedItemS)],
  ['first_run', firstRun, firstRunS],
  ['highlight', highlight, highlightS],
  ['live_match', liveMatch, liveMatchS],
  ['me', me, meS],
  ['notices', notices, arr(noticeS)],
  ['recorder_health', recorderHealth, arr(recorderHealthS)],
  ['upload_details', uploadDetails, arr(uploadDetailS)],
  ['upload_progress', uploadProgress, arr(uploadProgressS)],
];

describe('contract fixtures generated by csl-contracts', () => {
  it('schemas are type-identical to contracts.ts', () => {
    expect(typeChecks.every(Boolean)).toBe(true);
    expect(negativeChecks.some(Boolean)).toBe(false);
    for (const s of [wrongField, missingKey, optionalMismatch]) {
      expect(s.validate({ a: 'x' }, '$')).toEqual([]);
    }
  });

  it.each(FIXTURES)('%s matches the TypeScript contract', (_name, json, s) => {
    expect(s.validate(json, '$')).toEqual([]);
  });

  it('exercises every UploadStatus and HighlightKind variant (except forward-compat unknown)', () => {
    const clips = (clipList as unknown as C.ClipList).items;
    const uploads = new Set(clips.map((c) => c.upload.type));
    expect([...uploads].sort()).toEqual([
      'failed',
      'not_uploaded',
      'paused',
      'queued',
      'uploaded',
      'uploading',
    ]);
    const kinds = new Set(clips.flatMap((c) => c.highlight?.kinds.map((k) => k.type) ?? []));
    expect([...kinds].sort()).toEqual(
      [
        'clutch',
        'headshot',
        'kill',
        'kill_streak',
        'long_shot',
        'manual',
        'match_win',
        'multi_kill',
        'round_win',
        'team_wipe',
      ].sort(),
    );
  });

  it('every command error code round-trips', () => {
    const codes = (commandErrors as unknown as C.CommandErrorBody[]).map((e) => e.code);
    expect(new Set(codes).size).toBe(10);
  });

  it('ADR-0012/0013: no alive counts, voice and mic off by default', () => {
    expect(JSON.stringify(liveMatch)).not.toContain('alive');
    expect(JSON.stringify(statusLive)).not.toContain('alive');
    const s = appSettings as unknown as C.AppSettings;
    expect(s.audio.voice.enabled).toBe(false);
    expect(s.audio.microphone.enabled).toBe(false);
    expect(s.audio.include_voice_in_mix).toBe(false);
    expect(s.upload.upload_voice_tracks).toBe(false);
  });

  it('every AuthEvent variant is covered', () => {
    const states = (authEvents as unknown as C.AuthEvent[]).map((e) => e.state);
    expect(states.sort()).toEqual(['complete', 'denied', 'expired', 'failed', 'pending']);
  });
});

describe('schema DSL is strict', () => {
  it('rejects unknown keys, missing keys and wrong literals', () => {
    const s = obj({ a: str, b: opt(int), kind: lit('x', 'y') });
    expect(s.validate({ a: 'ok', kind: 'x' }, '$')).toEqual([]);
    expect(s.validate({ a: 'ok', kind: 'x', extra: 1 }, '$')).toEqual(['$.extra: unknown key']);
    expect(s.validate({ kind: 'z' }, '$')).toEqual([
      '$.a: missing',
      '$.kind: expected one of x|y, got "z"',
    ]);
  });

  it('rejects unknown enum variants', () => {
    expect(uploadStatus.validate({ type: 'exploded' }, '$')).toEqual([
      '$.type: unknown variant "exploded"',
    ]);
    expect(uploadStatus.validate({ type: 'uploading', bytes_sent: 1 }, '$')).toEqual([
      '$.bytes_total: missing',
    ]);
  });
});
