import {
  AudioLines,
  Clapperboard,
  CloudUpload,
  Download,
  FolderOpen,
  LogIn,
  Info,
  Keyboard,
  MonitorPlay,
  RotateCcw,
  Save,
  Timer,
  Trash2,
  UserRound,
  type LucideIcon,
} from 'lucide-react';
import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from 'react';
import { Crown } from '../components/brand/Crown';
import { PARTNER_DESCRIPTOR } from '../components/brand/partner';
import { Dialog } from '../components/Dialog';
import { GameAudioNotice } from '../components/GameAudioNotice';
import { useSteamSignIn } from '../components/SteamSignIn';
import { Wordmark } from '../components/Logo';
import { HotkeyInput } from '../components/HotkeyInput';
import { PLAYER_SHORTCUTS } from '../components/VideoPlayer';
import {
  Badge,
  Button,
  Card,
  Kbd,
  NumberInput,
  Segmented,
  Select,
  SegmentMeter,
  Slider,
  Spinner,
  TextInput,
  Toggle,
  cx,
} from '../components/ui';
import { api, isCommandError } from '../lib/api';
import type {
  AppInfo,
  AppSettings,
  AudioDeviceInfo,
  AudioSourceSettings,
  EncoderInfo,
  EncoderPreference,
  FolderKind,
  RateControl,
  VideoCodec,
} from '../lib/contracts';
import { formatBytes, formatDuration, formatKbps, formatLatencyHistogram } from '../lib/format';
import { FALLBACK_HELP, FALLBACK_LABEL, gameAudioModeLabel } from '../lib/gameAudio';
import {
  CAP_STEP_MB,
  CQP_REFERENCE_QP,
  SIZING_PRESETS,
  checkAgainstRam,
  estimateReplayMemory,
  presetEstimate,
  type RamCheck,
  type ReplayEstimate,
} from '../lib/replayEstimate';
import { LIMITS, validateSettings, type FieldErrors } from '../lib/settingsValidation';
import { navigate } from '../router';
import {
  meStore,
  pushToast,
  recorderHealthStore,
  refreshMe,
  settingsStore,
  statusStore,
  toastError,
} from '../state/app';
import { useStore } from '../state/store';
import { BANDWIDTH_OPTIONS } from './Uploads';

export const SECTIONS: { id: string; label: string; icon: LucideIcon }[] = [
  { id: 'video', label: 'Video', icon: MonitorPlay },
  { id: 'audio', label: 'Audio', icon: AudioLines },
  { id: 'replay', label: 'Replay buffer', icon: Timer },
  { id: 'clips', label: 'Clips', icon: Clapperboard },
  { id: 'uploads', label: 'Uploads', icon: CloudUpload },
  { id: 'hotkeys', label: 'Hotkeys', icon: Keyboard },
  { id: 'account', label: 'Account', icon: UserRound },
  { id: 'about', label: 'About', icon: Info },
];

type Patch = (fn: (draft: AppSettings) => AppSettings) => void;

// ---------------------------------------------------------------- layout helpers

function Row({
  label,
  description,
  error,
  children,
  stacked,
}: {
  label: string;
  description?: ReactNode;
  error?: string | undefined;
  children: (ids: { id: string; describedBy: string | undefined; invalid: boolean }) => ReactNode;
  stacked?: boolean;
}) {
  const id = useId();
  const descId = `${id}-d`;
  const errId = `${id}-e`;
  const describedBy =
    [description ? descId : null, error ? errId : null].filter(Boolean).join(' ') || undefined;
  return (
    <div className={cx('srow', stacked && 'srow--stacked', error && 'srow--invalid')}>
      <div className="srow__text">
        <label className="srow__label" htmlFor={id}>
          {label}
        </label>
        {description && (
          <p className="srow__desc" id={descId}>
            {description}
          </p>
        )}
        {error && (
          <p className="field__error" id={errId} role="alert">
            {error}
          </p>
        )}
      </div>
      <div className="srow__control">{children({ id, describedBy, invalid: Boolean(error) })}</div>
    </div>
  );
}

function Group({
  title,
  description,
  children,
  aside,
}: {
  title: string;
  description?: string;
  children: ReactNode;
  aside?: ReactNode;
}) {
  return (
    <Card className="sgroup">
      <header className="sgroup__head">
        <div>
          <h2 className="sgroup__title">{title}</h2>
          {description && <p className="sgroup__desc">{description}</p>}
        </div>
        {aside}
      </header>
      <div className="sgroup__rows">{children}</div>
    </Card>
  );
}

function Unavailable({ children }: { children: ReactNode }) {
  return <p className="unavailable">{children}</p>;
}

// ---------------------------------------------------------------- sections

const FPS_PRESETS = ['30', '60', '120', '144', '240'] as const;
const RESOLUTIONS = [
  { value: 'native', label: 'Native (game window)' },
  { value: '1920x1080', label: '1080p — 1920×1080' },
  { value: '2560x1440', label: '1440p — 2560×1440' },
  { value: '1280x720', label: '720p — 1280×720' },
  { value: 'custom', label: 'Custom…' },
];
const ENCODER_PREFS: { value: EncoderPreference; label: string }[] = [
  { value: 'auto', label: 'Automatic (best available)' },
  { value: 'nvidia', label: 'NVIDIA NVENC' },
  { value: 'amd', label: 'AMD AMF' },
  { value: 'intel', label: 'Intel Quick Sync' },
  { value: 'software', label: 'Software (CPU)' },
];

function vendorPref(e: EncoderInfo): EncoderPreference {
  if (!e.hardware) return 'software';
  switch (e.vendor) {
    case 'nvidia':
    case 'amd':
    case 'intel':
      return e.vendor;
    case 'microsoft':
    case 'other':
      return 'auto';
  }
}

function VideoSection({ s, patch, errors }: { s: AppSettings; patch: Patch; errors: FieldErrors }) {
  const status = useStore(statusStore);
  const [encoders, setEncoders] = useState<EncoderInfo[] | null>(null);
  const [encError, setEncError] = useState<string | null>(null);
  const connected = Boolean(status?.recorder_connected);
  useEffect(() => {
    let alive = true;
    api.listEncoders().then(
      (list) => alive && setEncoders(list),
      (err: unknown) => alive && setEncError(err instanceof Error ? err.message : String(err)),
    );
    return () => {
      alive = false;
    };
  }, [connected]);

  const v = s.video;
  const resKey =
    v.resolution.type === 'native' ? 'native' : `${v.resolution.width}x${v.resolution.height}`;
  const resSelect = RESOLUTIONS.some((r) => r.value === resKey) ? resKey : 'custom';
  const setVideo = (fn: (video: AppSettings['video']) => AppSettings['video']) =>
    patch((d) => ({ ...d, video: fn(d.video) }));
  const rc = v.rate_control;
  const codecSupported = (codec: VideoCodec) =>
    !encoders || encoders.some((e) => e.codecs.includes(codec));

  return (
    <>
      <Group title="Capture" description="What CSL Capture records and how smooth it is.">
        <Row
          label="Frame rate"
          description="Match your in-game cap for the smoothest clips. 30–240 fps."
          error={errors['video.fps']}
        >
          {({ id, describedBy, invalid }) => (
            <div className="inline-controls">
              <Segmented
                label="Frame rate presets"
                value={
                  FPS_PRESETS.find((p) => Number(p) === v.fps) ??
                  ('' as (typeof FPS_PRESETS)[number])
                }
                options={FPS_PRESETS.map((p) => ({ value: p, label: p }))}
                onChange={(p) => setVideo((x) => ({ ...x, fps: Number(p) }))}
              />
              <NumberInput
                id={id}
                aria-describedby={describedBy}
                aria-invalid={invalid || undefined}
                min={LIMITS.fps[0]}
                max={LIMITS.fps[1]}
                value={v.fps}
                suffix="fps"
                className="input-affix--narrow"
                onValue={(fps) => setVideo((x) => ({ ...x, fps }))}
              />
            </div>
          )}
        </Row>
        <Row
          label="Resolution"
          description="Scaling happens on the GPU. Native keeps every pixel of the game window."
          error={errors['video.resolution.width'] ?? errors['video.resolution.height']}
        >
          {({ id, describedBy, invalid }) => (
            <div className="inline-controls">
              <Select
                id={id}
                aria-describedby={describedBy}
                aria-invalid={invalid || undefined}
                value={resSelect}
                onChange={(e) => {
                  const val = e.target.value;
                  setVideo((x) => ({
                    ...x,
                    resolution:
                      val === 'native'
                        ? { type: 'native' }
                        : val === 'custom'
                          ? {
                              type: 'fit',
                              width: x.resolution.type === 'fit' ? x.resolution.width : 1920,
                              height: x.resolution.type === 'fit' ? x.resolution.height : 1080,
                            }
                          : {
                              type: 'fit',
                              width: Number(val.split('x')[0]),
                              height: Number(val.split('x')[1]),
                            },
                  }));
                }}
              >
                {RESOLUTIONS.map((r) => (
                  <option key={r.value} value={r.value}>
                    {r.label}
                  </option>
                ))}
              </Select>
              {resSelect === 'custom' && v.resolution.type === 'fit' && (
                <>
                  <NumberInput
                    aria-label="Width"
                    value={v.resolution.width}
                    suffix="px"
                    className="input-affix--narrow"
                    onValue={(width) =>
                      setVideo((x) => ({
                        ...x,
                        resolution: {
                          type: 'fit',
                          width,
                          height: x.resolution.type === 'fit' ? x.resolution.height : 1080,
                        },
                      }))
                    }
                  />
                  <NumberInput
                    aria-label="Height"
                    value={v.resolution.height}
                    suffix="px"
                    className="input-affix--narrow"
                    onValue={(height) =>
                      setVideo((x) => ({
                        ...x,
                        resolution: {
                          type: 'fit',
                          height,
                          width: x.resolution.type === 'fit' ? x.resolution.width : 1920,
                        },
                      }))
                    }
                  />
                </>
              )}
            </div>
          )}
        </Row>
        <Row
          label="Capture source"
          description="Following the Rust window means alt-tabbing never records your desktop."
          error={errors['video.capture_target.exe_name'] ?? errors['video.capture_target.index']}
        >
          {({ id, describedBy, invalid }) => (
            <div className="inline-controls">
              <Segmented
                label="Capture source"
                value={v.capture_target.type}
                options={[
                  { value: 'game_window', label: 'Game window' },
                  { value: 'monitor', label: 'Monitor' },
                ]}
                onChange={(t) =>
                  setVideo((x) => ({
                    ...x,
                    capture_target:
                      t === 'game_window'
                        ? { type: 'game_window', exe_name: 'RustClient.exe' }
                        : { type: 'monitor', index: 0 },
                  }))
                }
              />
              {v.capture_target.type === 'game_window' ? (
                <TextInput
                  id={id}
                  aria-describedby={describedBy}
                  aria-invalid={invalid || undefined}
                  className="input--md"
                  value={v.capture_target.exe_name}
                  onChange={(e) =>
                    setVideo((x) => ({
                      ...x,
                      capture_target: { type: 'game_window', exe_name: e.target.value },
                    }))
                  }
                  spellCheck={false}
                />
              ) : (
                <NumberInput
                  id={id}
                  aria-describedby={describedBy}
                  aria-invalid={invalid || undefined}
                  value={v.capture_target.index}
                  min={0}
                  max={LIMITS.monitorIndexMax}
                  className="input-affix--narrow"
                  suffix="#"
                  onValue={(index) =>
                    setVideo((x) => ({ ...x, capture_target: { type: 'monitor', index } }))
                  }
                />
              )}
            </div>
          )}
        </Row>
        <Row
          label="Record cursor"
          description="Usually off for Rust — the crosshair is drawn by the game."
        >
          {({ id }) => (
            <Toggle
              id={id}
              label="Record cursor"
              checked={v.capture_cursor}
              onChange={(capture_cursor) => setVideo((x) => ({ ...x, capture_cursor }))}
            />
          )}
        </Row>
      </Group>

      <Group
        title="Encoding"
        description="Hardware encoders keep the performance cost to a few percent."
        aside={
          encoders ? (
            <Badge tone="success">{encoders.length} encoders detected</Badge>
          ) : (
            <Badge>Not detected</Badge>
          )
        }
      >
        <Row
          label="Encoder"
          description={
            encoders
              ? 'Detected on this PC by the recorder.'
              : 'Detected encoders appear here once the recorder is running. Automatic picks the best one.'
          }
        >
          {({ id, describedBy, invalid }) => (
            <Select
              id={id}
              aria-describedby={describedBy}
              aria-invalid={invalid || undefined}
              value={v.encoder}
              onChange={(e) =>
                setVideo((x) => ({ ...x, encoder: e.target.value as EncoderPreference }))
              }
            >
              {ENCODER_PREFS.map((p) => {
                const found = encoders?.find((e) => vendorPref(e) === p.value);
                const missing = encoders !== null && p.value !== 'auto' && !found;
                return (
                  <option key={p.value} value={p.value} disabled={missing}>
                    {found ? `${found.name}${found.hardware ? '' : ' (CPU)'}` : p.label}
                    {missing ? ' — not available' : ''}
                  </option>
                );
              })}
            </Select>
          )}
        </Row>
        {encError && !encoders && <Unavailable>{encError}</Unavailable>}
        <Row
          label="Codec"
          description="H.264 plays everywhere. HEVC and AV1 are smaller but need a recent GPU to encode and play."
        >
          {() => (
            <Segmented
              label="Codec"
              value={v.codec}
              options={(['h264', 'hevc', 'av1'] as const)
                .filter(codecSupported)
                .map((c) => ({ value: c, label: c === 'h264' ? 'H.264' : c.toUpperCase() }))}
              onChange={(codec) => setVideo((x) => ({ ...x, codec }))}
            />
          )}
        </Row>
        <Row
          label="Rate control"
          description="VBR balances quality and size. CBR is predictable for uploads. CQP keeps constant quality."
          error={
            errors['video.rate_control.kbps'] ??
            errors['video.rate_control.target_kbps'] ??
            errors['video.rate_control.max_kbps'] ??
            errors['video.rate_control.qp']
          }
        >
          {() => (
            <div className="inline-controls">
              <Segmented
                label="Rate control mode"
                value={rc.type}
                options={[
                  { value: 'vbr', label: 'VBR' },
                  { value: 'cbr', label: 'CBR' },
                  { value: 'cqp', label: 'CQP' },
                ]}
                onChange={(t) =>
                  setVideo((x) => ({
                    ...x,
                    rate_control: (t === 'vbr'
                      ? { type: 'vbr', target_kbps: 30_000, max_kbps: 45_000 }
                      : t === 'cbr'
                        ? { type: 'cbr', kbps: 30_000 }
                        : { type: 'cqp', qp: 20 }) satisfies RateControl,
                  }))
                }
              />
              {rc.type === 'vbr' && (
                <>
                  <NumberInput
                    aria-label="Target bitrate"
                    value={rc.target_kbps}
                    step={1000}
                    suffix="kbps"
                    className="input-affix--mid"
                    onValue={(target_kbps) =>
                      setVideo((x) => ({ ...x, rate_control: { ...rc, target_kbps } }))
                    }
                  />
                  <NumberInput
                    aria-label="Peak bitrate"
                    value={rc.max_kbps}
                    step={1000}
                    suffix="peak"
                    className="input-affix--mid"
                    onValue={(max_kbps) =>
                      setVideo((x) => ({ ...x, rate_control: { ...rc, max_kbps } }))
                    }
                  />
                </>
              )}
              {rc.type === 'cbr' && (
                <NumberInput
                  aria-label="Bitrate"
                  value={rc.kbps}
                  step={1000}
                  suffix="kbps"
                  className="input-affix--mid"
                  onValue={(kbps) =>
                    setVideo((x) => ({ ...x, rate_control: { type: 'cbr', kbps } }))
                  }
                />
              )}
              {rc.type === 'cqp' && (
                <NumberInput
                  aria-label="Quantizer"
                  value={rc.qp}
                  min={0}
                  max={LIMITS.qpMax}
                  suffix="QP"
                  className="input-affix--narrow"
                  onValue={(qp) => setVideo((x) => ({ ...x, rate_control: { type: 'cqp', qp } }))}
                />
              )}
            </div>
          )}
        </Row>
        <Row
          label="Keyframe interval"
          description="Shorter intervals make clip start points more precise. 1 s is recommended."
          error={errors['video.keyframe_interval_ms']}
        >
          {({ id, describedBy, invalid }) => (
            <NumberInput
              id={id}
              aria-describedby={describedBy}
              aria-invalid={invalid || undefined}
              value={v.keyframe_interval_ms}
              step={250}
              min={LIMITS.keyframeMs[0]}
              max={LIMITS.keyframeMs[1]}
              suffix="ms"
              className="input-affix--mid"
              onValue={(keyframe_interval_ms) => setVideo((x) => ({ ...x, keyframe_interval_ms }))}
            />
          )}
        </Row>
      </Group>
    </>
  );
}

/**
 * The recorder captures at most this many voice apps at once (csl-audio `VOICE_SOURCE_CAP`,
 * F-03d). More names may be listed; the settings contract allows up to 16.
 */
const VOICE_APPS_AT_ONCE = 4;
const VOICE_APPS_HELP =
  'Executable names of your voice chat apps, comma separated, e.g. Discord.exe, ' +
  'ts3client_win64.exe (TeamSpeak 3) or mumble.exe. ' +
  `Up to ${VOICE_APPS_AT_ONCE} running apps are recorded at once, mixed into the Voice track. ` +
  'An app that launched the game, such as Steam, is never recorded as voice, so game audio stays out of the Voice track.';

const SOURCES = [
  {
    key: 'game',
    label: 'Game audio',
    desc: 'Only RustClient.exe — never your music or browser, unless the whole-PC fallback below is in use.',
    kind: 'output',
  },
  {
    key: 'voice',
    label: 'Voice chat',
    desc: 'Your team comms app, on its own track. Off by default; it stays on this PC unless you allow voice uploads.',
    kind: 'output',
  },
  {
    key: 'microphone',
    label: 'Microphone',
    desc: 'Your voice, on its own track. Off by default; it stays on this PC unless you allow voice uploads.',
    kind: 'input',
  },
] as const;

/** Meter range: -60 dBFS (empty) to 0 dBFS (full). */
function meterValue(levelDb: number): number {
  return (levelDb + 60) / 60;
}

function AudioSection({ s, patch, errors }: { s: AppSettings; patch: Patch; errors: FieldErrors }) {
  const [devices, setDevices] = useState<AudioDeviceInfo[] | null>(null);
  const [devError, setDevError] = useState<string | null>(null);
  const status = useStore(statusStore);
  const meters = status?.recorder_connected ? status.recorder.audio : [];
  useEffect(() => {
    let alive = true;
    api.listAudioDevices().then(
      (d) => alive && setDevices(d),
      (err: unknown) => alive && setDevError(err instanceof Error ? err.message : String(err)),
    );
    return () => {
      alive = false;
    };
  }, []);
  const setSource = (
    key: (typeof SOURCES)[number]['key'],
    fn: (src: AudioSourceSettings) => AudioSourceSettings,
  ) => patch((d) => ({ ...d, audio: { ...d.audio, [key]: fn(d.audio[key]) } }));

  return (
    <>
      <Group
        title="Sources"
        description="Each source is captured separately. Track 1 is the mix: game audio, plus voice only if you turn on “Voice in the mix” below."
      >
        {SOURCES.map((src) => {
          const cfg = s.audio[src.key];
          const list = devices?.filter((d) => d.kind === src.kind) ?? [];
          const meter = meters.find((m) => m.role === src.key && m.connected);
          return (
            <div key={src.key} className={cx('audio-src', !cfg.enabled && 'is-off')}>
              <Toggle
                label={src.label}
                description={src.desc}
                checked={cfg.enabled}
                onChange={(enabled) => setSource(src.key, (x) => ({ ...x, enabled }))}
              />
              <div className="audio-src__controls">
                <div className="audio-src__vol">
                  <span className="audio-src__cap">Volume</span>
                  <Slider
                    label={`${src.label} volume`}
                    value={Math.round(cfg.volume * 100)}
                    min={0}
                    max={200}
                    step={5}
                    disabled={!cfg.enabled}
                    format={(v) => `${v}%`}
                    onChange={(v) => setSource(src.key, (x) => ({ ...x, volume: v / 100 }))}
                  />
                </div>
                <div className="audio-src__level">
                  <span className="audio-src__cap">Level</span>
                  {meter && cfg.enabled ? (
                    <SegmentMeter
                      value={meterValue(meter.level_db)}
                      segments={24}
                      label={`${src.label} level`}
                      valueText={`${Math.round(meter.level_db)} dB`}
                    />
                  ) : (
                    <>
                      <SegmentMeter
                        value={0}
                        segments={24}
                        tone="muted"
                        label={`${src.label} level`}
                        valueText="Level unavailable"
                      />
                      <span className="audio-src__na">
                        {cfg.enabled ? 'Unavailable until the recorder runs' : 'Off'}
                      </span>
                    </>
                  )}
                </div>
                <div className="audio-src__device">
                  <span className="audio-src__cap">
                    {src.kind === 'input' ? 'Input device' : 'Output device'}
                  </span>
                  <Select
                    aria-label={`${src.label} device`}
                    value={cfg.device_id ?? ''}
                    disabled={!cfg.enabled || devices === null}
                    onChange={(e) =>
                      setSource(src.key, (x) => ({ ...x, device_id: e.target.value || null }))
                    }
                  >
                    <option value="">System default</option>
                    {list.map((d) => (
                      <option key={d.id} value={d.id}>
                        {d.name}
                        {d.is_default ? ' (default)' : ''}
                      </option>
                    ))}
                    {cfg.device_id && !list.some((d) => d.id === cfg.device_id) && (
                      <option value={cfg.device_id}>Saved device (not detected)</option>
                    )}
                  </Select>
                </div>
              </div>
              {errors[`audio.${src.key}.volume`] && (
                <p className="field__error">{errors[`audio.${src.key}.volume`]}</p>
              )}
              {src.key === 'game' && (
                <div className="audio-src__fallback">
                  <Toggle
                    label={FALLBACK_LABEL}
                    description={FALLBACK_HELP}
                    checked={s.audio.allow_system_loopback_fallback}
                    disabled={!cfg.enabled}
                    onChange={(allow_system_loopback_fallback) =>
                      patch((d) => ({
                        ...d,
                        audio: { ...d.audio, allow_system_loopback_fallback },
                      }))
                    }
                  />
                  <GameAudioNotice />
                </div>
              )}
            </div>
          );
        })}
        {devError && (
          <Unavailable>
            Device list unavailable: {devError} The system default devices will be used.
          </Unavailable>
        )}
      </Group>

      <Group title="Tracks & quality">
        <Row
          label="Voice apps"
          description={VOICE_APPS_HELP}
          error={errors['audio.voice_process_names']}
        >
          {({ id, describedBy, invalid }) => (
            <TextInput
              id={id}
              aria-describedby={describedBy}
              aria-invalid={invalid || undefined}
              className="input--md"
              spellCheck={false}
              value={s.audio.voice_process_names.join(', ')}
              onChange={(e) =>
                patch((d) => ({
                  ...d,
                  audio: {
                    ...d.audio,
                    voice_process_names: e.target.value
                      .split(',')
                      .map((x) => x.trim())
                      .filter(Boolean),
                  },
                }))
              }
            />
          )}
        </Row>
        <Row
          label="Separate tracks"
          description="Keep game, voice and mic on their own tracks as well as the mix."
        >
          {({ id }) => (
            <Toggle
              id={id}
              label="Separate tracks"
              checked={s.audio.separate_tracks}
              onChange={(separate_tracks) =>
                patch((d) => ({ ...d, audio: { ...d.audio, separate_tracks } }))
              }
            />
          )}
        </Row>
        <Row
          label="Voice in the mix"
          description="Also mix voice chat and microphone into track 1. Off: track 1 is game audio only, so a shared clip doesn't carry your comms (the whole-PC fallback above is the exception: it records everything your PC plays). On: while “Upload voice tracks” is off, clips whose only audio is that mix are not uploaded."
        >
          {({ id }) => (
            <Toggle
              id={id}
              label="Voice in the mix"
              checked={s.audio.include_voice_in_mix}
              onChange={(include_voice_in_mix) =>
                patch((d) => ({ ...d, audio: { ...d.audio, include_voice_in_mix } }))
              }
            />
          )}
        </Row>
        <Row label="Sample rate" error={errors['audio.sample_rate']}>
          {({ id }) => (
            <Select
              id={id}
              value={s.audio.sample_rate}
              onChange={(e) =>
                patch((d) => ({ ...d, audio: { ...d.audio, sample_rate: Number(e.target.value) } }))
              }
            >
              <option value={48000}>48 kHz</option>
              <option value={44100}>44.1 kHz</option>
            </Select>
          )}
        </Row>
        <Row label="Audio bitrate" error={errors['audio.bitrate_kbps']}>
          {({ id }) => (
            <Select
              id={id}
              value={s.audio.bitrate_kbps}
              onChange={(e) =>
                patch((d) => ({
                  ...d,
                  audio: { ...d.audio, bitrate_kbps: Number(e.target.value) },
                }))
              }
            >
              {[96, 128, 160, 192, 256, 320].map((b) => (
                <option key={b} value={b}>
                  {b} kbps
                </option>
              ))}
            </Select>
          )}
        </Row>
      </Group>
    </>
  );
}

const MIB = 1024 * 1024;

/** "1.3–1.4 GB", "797 MB–1.1 GB", or one figure when both ends print the same. */
function formatByteRange(low: number, high: number): string {
  const a = formatBytes(low);
  const b = formatBytes(high);
  if (a === b) return a;
  const [av, au] = a.split(' ');
  const [, bu] = b.split(' ');
  return au === bu ? `${av ?? a}–${b}` : `${a}–${b}`;
}

/** `get_app_info`, fetched once per mount (no polling). */
function useAppInfo(): AppInfo | null {
  const [info, setInfo] = useState<AppInfo | null>(null);
  useEffect(() => {
    let live = true;
    api.getAppInfo().then(
      (i) => {
        if (live) setInfo(i);
      },
      () => {
        if (live) setInfo(null);
      },
    );
    return () => {
      live = false;
    };
  }, []);
  return info;
}

/** T77-11: why a suggested limit is a lot for this PC, and what fits instead. */
function RamAdvice({ ram }: { ram: RamCheck }) {
  const total = formatBytes(ram.totalBytes, 0);
  return (
    <>
      {' '}
      {ram.exceedsRam
        ? `That is more than this PC's ${total} of memory.`
        : `That is more than a quarter of this PC's ${total} of memory, which the game needs too.`}{' '}
      {ram.shorter ? (
        <>
          A <span className="tabular">{formatDuration(ram.shorter.seconds * 1000)}</span> buffer
          fits in <span className="tabular">{formatBytes(ram.shorter.capMb * MIB, 1)}</span>.
        </>
      ) : (
        'Even the shortest buffer needs more: lower the bitrate or resolution.'
      )}
    </>
  );
}

/** P-H6: what the current settings need, and why (measured overhead vs estimated bitrate). */
function MemoryEstimate({
  est,
  s,
  ram,
}: {
  est: ReplayEstimate;
  s: AppSettings;
  ram: RamCheck | null;
}) {
  const cap = s.replay.max_memory_mb * MIB;
  const rc = s.video.rate_control;
  const { frame } = est;
  return (
    <>
      The buffer needs about{' '}
      <strong className="tabular">
        {formatByteRange(est.residentBytes.low, est.residentBytes.high)}
      </strong>{' '}
      (estimate: bitrate × length, plus 2–12 % buffer overhead from a synthetic benchmark).
      {est.bitrateIsEstimate && (
        <>
          {' '}
          CQP has no fixed bitrate, so this assumes about{' '}
          <span className="tabular">{formatKbps(est.videoKbps.avg)}</span> for {frame.width}×
          {frame.height} at {frame.fps} fps
          {frame.source === 'assumed' && ' (Native: 1080p assumed until the recorder reports it)'}
          {frame.source === 'capture' && ' (current capture size)'} — an estimate, not a
          measurement.
          {rc.type === 'cqp' && rc.qp < CQP_REFERENCE_QP && ' A QP below 20 needs more.'}
          {rc.type === 'cqp' && rc.qp > CQP_REFERENCE_QP && ' A QP above 20 needs less.'}
        </>
      )}
      {est.residentBytes.high > cap && (
        <span className="warn-text">
          {' '}
          The limit is lower, so older footage is dropped sooner. Suggested limit:{' '}
          <span className="tabular">{formatBytes(est.suggestedCapMb * MIB, 1)}</span>.
          {ram?.overBudget && <RamAdvice ram={ram} />}
        </span>
      )}
    </>
  );
}

/** P-H6: suggested limits for the high-end profiles at the player's buffer length. */
function SizingGuide({ s }: { s: AppSettings }) {
  const titleId = useId();
  return (
    <div className="sizing-guide">
      <p className="sizing-guide__title" id={titleId}>
        Sizing guide for a {formatDuration(s.replay.buffer_seconds * 1000)} buffer
      </p>
      <table className="sizing-guide__table" aria-labelledby={titleId}>
        <thead>
          <tr>
            <th scope="col">Profile</th>
            <th scope="col">Bitrate (estimate)</th>
            <th scope="col">Needs about</th>
            <th scope="col">Suggested limit</th>
          </tr>
        </thead>
        <tbody>
          {SIZING_PRESETS.map((p) => {
            const e = presetEstimate(s, p);
            return (
              <tr key={p.label}>
                <th scope="row">{p.label}</th>
                <td className="tabular">{formatKbps(e.videoKbps.avg)}</td>
                <td className="tabular">{formatBytes(e.residentBytes.high)}</td>
                <td className="tabular">{formatBytes(e.suggestedCapMb * MIB, 1)}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
      <p className="sizing-guide__note">
        Bitrates are estimates for constant quality (CQP {CQP_REFERENCE_QP}), scaled with resolution
        × frame rate — not measured, and on the high side at high frame rates. With CBR or VBR,
        memory follows the bitrate you set, not the resolution. The limit is a ceiling: the buffer
        only uses what the encoder produces.
      </p>
    </div>
  );
}

function ReplaySection({
  s,
  patch,
  errors,
}: {
  s: AppSettings;
  patch: Patch;
  errors: FieldErrors;
}) {
  const status = useStore(statusStore);
  const capture =
    status?.recorder_connected === true
      ? { width: status.recorder.capture_width, height: status.recorder.capture_height }
      : null;
  const est = estimateReplayMemory(s, capture);
  const info = useAppInfo();
  const ram = checkAgainstRam(s, capture, info?.total_memory_bytes);
  const cap = s.replay.max_memory_mb * MIB;
  const needsMore = est.residentBytes.high > cap;
  const shorter = needsMore ? ram?.shorter : null;
  // Never applied on their own: each button changes one setting when the player clicks it.
  const applySuggested = () =>
    patch((d) => ({ ...d, replay: { ...d.replay, max_memory_mb: est.suggestedCapMb } }));
  const applyShorter = (buffer_seconds: number) =>
    patch((d) => ({ ...d, replay: { ...d.replay, buffer_seconds } }));
  return (
    <>
      <Group
        title="Replay buffer"
        description="Encoded video is kept in RAM — nothing is written to disk until a clip is saved."
      >
        <Row
          label="Start buffer automatically"
          description="Arm the buffer whenever CSL Capture starts."
        >
          {({ id }) => (
            <Toggle
              id={id}
              label="Start buffer automatically"
              checked={s.replay.enabled}
              onChange={(enabled) => patch((d) => ({ ...d, replay: { ...d.replay, enabled } }))}
            />
          )}
        </Row>
        <Row
          label="Buffer length"
          description="How far back a clip can reach."
          error={errors['replay.buffer_seconds']}
          stacked
        >
          {({ id, describedBy }) => (
            <Slider
              id={id}
              describedBy={describedBy}
              label="Buffer length"
              value={s.replay.buffer_seconds}
              min={LIMITS.bufferSeconds[0]}
              max={600}
              step={10}
              format={(v) => formatDuration(v * 1000)}
              onChange={(buffer_seconds) =>
                patch((d) => ({ ...d, replay: { ...d.replay, buffer_seconds } }))
              }
            />
          )}
        </Row>
        <Row
          label="Memory limit"
          description={<MemoryEstimate est={est} s={s} ram={ram} />}
          error={errors['replay.max_memory_mb']}
          stacked
        >
          {({ id, describedBy }) => (
            <div className="memory-limit">
              <Slider
                id={id}
                describedBy={describedBy}
                label="Memory limit"
                value={s.replay.max_memory_mb}
                min={LIMITS.bufferMemoryMb[0]}
                max={LIMITS.bufferMemoryMb[1]}
                step={CAP_STEP_MB}
                format={(v) => formatBytes(v * MIB, 1)}
                onChange={(max_memory_mb) =>
                  patch((d) => ({ ...d, replay: { ...d.replay, max_memory_mb } }))
                }
              />
              {needsMore && (
                <div className="memory-limit__actions">
                  {shorter && (
                    <Button
                      size="sm"
                      variant="secondary"
                      onClick={() => applyShorter(shorter.seconds)}
                    >
                      Use a {formatDuration(shorter.seconds * 1000)} buffer
                    </Button>
                  )}
                  {!ram?.exceedsRam && (
                    <Button size="sm" variant="secondary" onClick={applySuggested}>
                      Use {formatBytes(est.suggestedCapMb * MIB, 1)}
                    </Button>
                  )}
                </div>
              )}
            </div>
          )}
        </Row>
        <SizingGuide s={s} />
      </Group>
      <Group title="Startup">
        <Row
          label="Launch when Windows starts"
          description="So the buffer is ready before your match."
        >
          {({ id }) => (
            <Toggle
              id={id}
              label="Launch when Windows starts"
              checked={s.launch_on_startup}
              onChange={(launch_on_startup) => patch((d) => ({ ...d, launch_on_startup }))}
            />
          )}
        </Row>
        <Row label="Start minimized to tray" description="Applies to launches at Windows sign-in.">
          {({ id }) => (
            <Toggle
              id={id}
              label="Start minimized to tray"
              checked={s.start_minimized}
              onChange={(start_minimized) => patch((d) => ({ ...d, start_minimized }))}
            />
          )}
        </Row>
      </Group>
    </>
  );
}

function ClipsSection({ s, patch, errors }: { s: AppSettings; patch: Patch; errors: FieldErrors }) {
  const c = s.clips;
  const set = (fn: (x: AppSettings['clips']) => AppSettings['clips']) =>
    patch((d) => ({ ...d, clips: fn(d.clips) }));
  return (
    <>
      <Group
        title="Automatic clips"
        description="Highlights come from the tournament server's signed match events."
      >
        <Row
          label="Auto-clip highlights"
          description="Save a clip whenever CSL reports a highlight for you."
        >
          {({ id }) => (
            <Toggle
              id={id}
              label="Auto-clip highlights"
              checked={c.auto_clip}
              onChange={(auto_clip) => set((x) => ({ ...x, auto_clip }))}
            />
          )}
        </Row>
        <Row
          label="Minimum score"
          description="Skip smaller highlights. 20 keeps most kills; 60+ keeps only the big ones."
          error={errors['clips.min_score']}
          stacked
        >
          {({ id, describedBy }) => (
            <Slider
              id={id}
              describedBy={describedBy}
              label="Minimum score"
              value={c.min_score}
              min={0}
              max={100}
              step={5}
              disabled={!c.auto_clip}
              onChange={(min_score) => set((x) => ({ ...x, min_score }))}
            />
          )}
        </Row>
        <Row
          label="Before the highlight"
          description="Seconds kept before the highlight starts."
          error={errors['clips.pre_roll_ms']}
          stacked
        >
          {({ id, describedBy }) => (
            <Slider
              id={id}
              describedBy={describedBy}
              label="Pre-roll"
              value={c.pre_roll_ms / 1000}
              min={0}
              max={LIMITS.preRollMsMax / 1000}
              step={1}
              format={(v) => `${v} s`}
              onChange={(v) => set((x) => ({ ...x, pre_roll_ms: v * 1000 }))}
            />
          )}
        </Row>
        <Row
          label="After the highlight"
          description="Seconds kept after the highlight ends."
          error={errors['clips.post_roll_ms']}
          stacked
        >
          {({ id, describedBy }) => (
            <Slider
              id={id}
              describedBy={describedBy}
              label="Post-roll"
              value={c.post_roll_ms / 1000}
              min={0}
              max={LIMITS.postRollMsMax / 1000}
              step={1}
              format={(v) => `${v} s`}
              onChange={(v) => set((x) => ({ ...x, post_roll_ms: v * 1000 }))}
            />
          )}
        </Row>
      </Group>
      <Group title="Manual clips & files">
        <Row
          label="Manual clip length"
          description={`How much the save-clip hotkey keeps (${s.hotkeys.save_clip}).`}
          error={errors['clips.manual_clip_seconds']}
          stacked
        >
          {({ id, describedBy }) => (
            <Slider
              id={id}
              describedBy={describedBy}
              label="Manual clip length"
              value={c.manual_clip_seconds}
              min={LIMITS.manualClipSeconds[0]}
              max={Math.min(LIMITS.manualClipSeconds[1], Math.max(10, s.replay.buffer_seconds))}
              step={5}
              format={(v) => `${v} s`}
              onChange={(manual_clip_seconds) => set((x) => ({ ...x, manual_clip_seconds }))}
            />
          )}
        </Row>
        <Row
          label="Clips folder"
          description="Leave on default to use Videos\CSL Capture."
          error={errors['clips.output_dir']}
        >
          {({ id, describedBy, invalid }) => (
            <div className="inline-controls">
              <Segmented
                label="Clips folder"
                value={c.output_dir === null ? 'default' : 'custom'}
                options={[
                  { value: 'default', label: 'Default' },
                  { value: 'custom', label: 'Custom' },
                ]}
                onChange={(m) =>
                  set((x) => ({ ...x, output_dir: m === 'default' ? null : (x.output_dir ?? '') }))
                }
              />
              {c.output_dir !== null && (
                <TextInput
                  id={id}
                  aria-describedby={describedBy}
                  aria-invalid={invalid || undefined}
                  className="input--lg"
                  placeholder="D:\Clips\CSL"
                  spellCheck={false}
                  value={c.output_dir}
                  onChange={(e) => set((x) => ({ ...x, output_dir: e.target.value }))}
                />
              )}
            </div>
          )}
        </Row>
      </Group>
    </>
  );
}

function UploadsSection({
  s,
  patch,
  errors,
}: {
  s: AppSettings;
  patch: Patch;
  errors: FieldErrors;
}) {
  const u = s.upload;
  const set = (fn: (x: AppSettings['upload']) => AppSettings['upload']) =>
    patch((d) => ({ ...d, upload: fn(d.upload) }));
  const options = (BANDWIDTH_OPTIONS as readonly number[]).includes(u.max_upload_kbps)
    ? BANDWIDTH_OPTIONS
    : [...BANDWIDTH_OPTIONS, u.max_upload_kbps];
  return (
    <Group title="Uploads" description="Clips upload to CSL Capture cloud in resumable parts.">
      <Row
        label="Upload clips automatically"
        description="New highlight clips join the upload queue as soon as they are saved."
      >
        {({ id }) => (
          <Toggle
            id={id}
            label="Upload clips automatically"
            checked={u.auto_upload}
            onChange={(auto_upload) => set((x) => ({ ...x, auto_upload }))}
          />
        )}
      </Row>
      <Row label="Bandwidth limit" error={errors['upload.max_upload_kbps']}>
        {({ id }) => (
          <Select
            id={id}
            value={u.max_upload_kbps}
            onChange={(e) => set((x) => ({ ...x, max_upload_kbps: Number(e.target.value) }))}
          >
            {options.map((k) => (
              <option key={k} value={k}>
                {formatKbps(k)}
              </option>
            ))}
          </Select>
        )}
      </Row>
      <Row
        label="Throttle during matches"
        description="Keeps your ping clean while a CSL match is live."
      >
        {({ id }) => (
          <Toggle
            id={id}
            label="Throttle during matches"
            checked={u.throttle_during_match}
            onChange={(throttle_during_match) => set((x) => ({ ...x, throttle_during_match }))}
          />
        )}
      </Row>
      <Row label="In-match limit" error={errors['upload.in_match_max_upload_kbps']}>
        {({ id, describedBy, invalid }) => (
          <NumberInput
            id={id}
            aria-describedby={describedBy}
            aria-invalid={invalid || undefined}
            disabled={!u.throttle_during_match}
            value={u.in_match_max_upload_kbps}
            step={250}
            suffix="kbps"
            className="input-affix--mid"
            onValue={(in_match_max_upload_kbps) => set((x) => ({ ...x, in_match_max_upload_kbps }))}
          />
        )}
      </Row>
      <Row
        label="Upload voice tracks"
        description="Off: voice chat and microphone are removed from the copy that is uploaded, including a game-audio mix that contains them; a clip whose only audio has voice in it is not uploaded. Your local clip keeps everything. On: anyone who can watch the clip online can hear your comms."
      >
        {({ id }) => (
          <Toggle
            id={id}
            label="Upload voice tracks"
            checked={u.upload_voice_tracks}
            onChange={(upload_voice_tracks) => set((x) => ({ ...x, upload_voice_tracks }))}
          />
        )}
      </Row>
    </Group>
  );
}

const IN_APP_SHORTCUTS: readonly [string, string][] = [
  ['Ctrl+F', 'Search clips'],
  ['Esc', 'Close dialog / clear selection'],
  ...PLAYER_SHORTCUTS.map(([k, v]): [string, string] => [k, `Player: ${v.toLowerCase()}`]),
];

function HotkeysSection({
  s,
  patch,
  errors,
}: {
  s: AppSettings;
  patch: Patch;
  errors: FieldErrors;
}) {
  return (
    <>
      <Group
        title="Global hotkeys"
        description="Work while Rust is focused. Click a shortcut, then press the new combination."
      >
        <Row
          label="Save clip"
          description={`Saves the last ${s.clips.manual_clip_seconds} seconds.`}
          error={errors['hotkeys.save_clip']}
        >
          {({ id, describedBy, invalid }) => (
            <HotkeyInput
              id={id}
              describedBy={describedBy}
              invalid={invalid}
              value={s.hotkeys.save_clip}
              onChange={(save_clip) =>
                patch((d) => ({ ...d, hotkeys: { ...d.hotkeys, save_clip } }))
              }
            />
          )}
        </Row>
        <Row label="Start / stop buffer" error={errors['hotkeys.toggle_buffer']}>
          {({ id, describedBy, invalid }) => (
            <HotkeyInput
              id={id}
              describedBy={describedBy}
              invalid={invalid}
              value={s.hotkeys.toggle_buffer}
              onChange={(toggle_buffer) =>
                patch((d) => ({ ...d, hotkeys: { ...d.hotkeys, toggle_buffer } }))
              }
            />
          )}
        </Row>
      </Group>
      <Group
        title="In-app shortcuts"
        description="Fixed shortcuts while the CSL Capture window is focused."
      >
        <dl className="shortcut-table">
          {IN_APP_SHORTCUTS.map(([keys, action]) => (
            <div key={keys}>
              <dt>{action}</dt>
              <dd>
                <Kbd>{keys}</Kbd>
              </dd>
            </div>
          ))}
        </dl>
      </Group>
    </>
  );
}

function AccountSection() {
  const { me } = useStore(meStore);
  const status = useStore(statusStore);
  return (
    <Group title="Account">
      <Row
        label={me ? me.display_name : 'Not logged in'}
        description={
          me
            ? `SteamID ${me.steam_id}${me.csl_account ? ` · CSL: ${me.csl_account.display_name}` : ' · no CSL account linked'}`
            : 'Login with Steam to enable auto-clips from CSL scrims and matches, and cloud uploads.'
        }
      >
        {() => (
          <Button variant={me ? 'secondary' : 'primary'} onClick={() => navigate('/tournament')}>
            {me ? 'Manage account' : 'Login with Steam'}
          </Button>
        )}
      </Row>
      <Row
        label="Cloud connection"
        description="Realtime link used for live matches and highlight detection."
      >
        {() => (
          <Badge tone={status?.realtime_connected ? 'success' : 'neutral'}>
            {status?.realtime_connected ? 'Connected' : 'Offline'}
          </Badge>
        )}
      </Row>
      {me && <AccountDataRows />}
    </Group>
  );
}

/** Export (GDPR Art. 15/20) and deletion of the cloud account. */
function AccountDataRows() {
  const [exporting, setExporting] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleting, setDeleting] = useState(false);

  const exportData = async () => {
    setExporting(true);
    try {
      const res = await api.exportAccountData();
      pushToast({
        level: 'success',
        title: 'Data exported',
        body: `Saved ${formatBytes(res.bytes)} to ${res.path}`,
      });
    } catch (err) {
      toastError('Export failed', err);
    } finally {
      setExporting(false);
    }
  };

  // SEC-204: deletion needs a recent login. On `reauth_required` the dialog asks for a fresh
  // Steam login and retries the deletion once that login completes.
  const [needsReauth, setNeedsReauth] = useState(false);
  const deleteAccount = async () => {
    setDeleting(true);
    try {
      await api.deleteAccount();
      setConfirmDelete(false);
      setNeedsReauth(false);
      await refreshMe();
      pushToast({
        level: 'success',
        title: 'Account deleted',
        body: 'Your cloud account, uploaded clips and highlights were deleted. Local clips are untouched.',
      });
    } catch (err) {
      if (isCommandError(err, 'reauth_required')) setNeedsReauth(true);
      else toastError('Could not delete the account', err);
    } finally {
      setDeleting(false);
    }
  };
  // The SteamID whose deletion waits for the re-login started from the delete dialog.
  const retryFor = useRef<string | null>(null);
  const reauth = useSteamSignIn(() => {
    const expected = retryFor.current;
    if (expected === null) return;
    retryFor.current = null;
    setNeedsReauth(false);
    void (async () => {
      // Only delete the account the user confirmed, never one they switched to while
      // logging in again.
      const now = await api.getMe().catch(() => null);
      if (now?.steam_id !== expected) {
        pushToast({
          level: 'warning',
          title: 'Nothing was deleted',
          body: 'You logged in with a different Steam account. Open Delete account again to delete this one.',
        });
        return;
      }
      setConfirmDelete(true);
      await deleteAccount();
    })();
  });
  const signInAgain = () => {
    // One dialog at a time: the login dialog replaces the confirmation until it completes.
    retryFor.current = meStore.get().me?.steam_id ?? null;
    setConfirmDelete(false);
    void reauth.start();
  };
  const closeDelete = () => {
    retryFor.current = null;
    setConfirmDelete(false);
    setNeedsReauth(false);
  };

  return (
    <>
      <Row
        label="Export my data"
        description="Download everything CSL Capture cloud stores about you as a JSON file (saved to Downloads)."
      >
        {() => (
          <Button variant="secondary" icon={Download} busy={exporting} onClick={exportData}>
            Export
          </Button>
        )}
      </Row>
      <Row
        label="Delete account"
        description="Permanently delete your cloud account, uploaded clips and highlights. Clips on this PC are kept."
      >
        {() => (
          <Button variant="danger" icon={Trash2} onClick={() => setConfirmDelete(true)}>
            Delete account
          </Button>
        )}
      </Row>
      <Dialog
        open={confirmDelete}
        tone="danger"
        title="Delete your CSL Capture account?"
        description={
          needsReauth
            ? 'For your security, log in with Steam again to confirm it is you. Your account is deleted as soon as the login completes.'
            : 'This permanently deletes your cloud account, your uploaded clips, your highlights and your name as editor on clips you reviewed. It cannot be undone. Clips saved on this PC are not deleted.'
        }
        onClose={closeDelete}
        footer={
          <>
            <Button variant="ghost" onClick={closeDelete}>
              Cancel
            </Button>
            {needsReauth ? (
              <Button variant="danger" icon={LogIn} busy={reauth.busy} onClick={signInAgain}>
                Log in again
              </Button>
            ) : (
              <Button variant="danger" icon={Trash2} busy={deleting} onClick={deleteAccount}>
                Delete account
              </Button>
            )}
          </>
        }
      >
        {!needsReauth && (
          <div className="inline-note">
            <Info size={16} aria-hidden />
            <div>
              <p className="inline-note__title">Kept after deletion</p>
              <ul className="inline-note__list">
                <li>
                  Match telemetry from CSL tournament servers (kills, rounds) for up to 90 days.
                </li>
                <li>Match rosters and results, which are part of the tournament record.</li>
              </ul>
            </div>
          </div>
        )}
      </Dialog>
      {reauth.dialog}
    </>
  );
}

const PROCESS_STATE_LABEL = {
  starting: 'Starting',
  running: 'Running',
  restarting: 'Restarting',
  stopped: 'Stopped',
} as const;

const LICENSES = [
  ['Tauri', 'MIT / Apache-2.0'],
  ['React', 'MIT'],
  ['Lucide icons', 'ISC'],
  ['Inter typeface', 'SIL OFL 1.1'],
  ['Roboto Condensed typeface', 'SIL OFL 1.1'],
  ['Kaushan Script typeface', 'SIL OFL 1.1'],
] as const;

function AboutSection() {
  const info = useAppInfo();
  const health = useStore(recorderHealthStore);
  const status = useStore(statusStore);
  const open = (kind: FolderKind) =>
    api.openFolder(kind).catch((e: unknown) => toastError('Could not open folder', e));
  return (
    <>
      <Card className="about-brand" accent aria-label="About CSL Capture">
        <Wordmark large />
        <p className="about-brand__partner">
          <Crown size={14} /> {PARTNER_DESCRIPTOR}
        </p>
        <p className="about-brand__note">
          Replay buffer and auto-clipping for CSL scrims and matches. CSL artwork is supplied by the
          Competitive Scrim League for use in CSL Capture.
        </p>
      </Card>
      <Group title="CSL Capture">
        {info ? (
          <dl className="about">
            <div>
              <dt>Version</dt>
              <dd className="tabular">{info.version}</dd>
            </div>
            <div>
              <dt>Runtime</dt>
              <dd className="tabular">
                Tauri {info.tauri_version} · protocol v{info.protocol_version}
              </dd>
            </div>
            <div>
              <dt>App ID</dt>
              <dd>{info.identifier}</dd>
            </div>
            <div>
              <dt>Cloud</dt>
              <dd>{info.api_base_url ?? 'Not configured in this build'}</dd>
            </div>
          </dl>
        ) : (
          <Spinner label="Loading app info" />
        )}
      </Group>
      <Group title="Recorder">
        <dl className="about">
          <div>
            <dt>Process</dt>
            <dd>
              {health ? PROCESS_STATE_LABEL[health.state] : 'Unknown'}
              {health?.restart_in_ms != null &&
                ` · next try in ${Math.ceil(health.restart_in_ms / 1000)} s`}
            </dd>
          </div>
          <div>
            <dt>Build</dt>
            <dd className="tabular">{health?.build ?? '—'}</dd>
          </div>
          <div>
            <dt>Crashes</dt>
            <dd className="about__action">
              <span className="tabular">{health?.crash_count ?? 0} since the app started</span>
              <Button
                size="sm"
                variant="ghost"
                icon={FolderOpen}
                title="Crash reports and dumps stay on this PC"
                onClick={() => void open('crashes')}
              >
                Open crash folder
              </Button>
            </dd>
          </div>
          <div>
            <dt>Game audio</dt>
            <dd>
              {gameAudioModeLabel(
                status?.recorder_connected ? status.recorder.game_audio_mode : null,
              )}
            </dd>
          </div>
          <div>
            <dt>Encode latency</dt>
            <dd className="tabular">
              {formatLatencyHistogram(
                status?.recorder_connected ? status.recorder.encode_latency_histogram : null,
              )}
            </dd>
          </div>
          {health?.last_error && (
            <div>
              <dt>Last error</dt>
              <dd>{health.last_error}</dd>
            </div>
          )}
        </dl>
        <GameAudioNotice settingsLink className="about-note" />
      </Group>
      <Group title="Folders">
        {(
          [
            ['clips', 'Clips', info?.clips_dir],
            ['logs', 'Logs', info?.logs_dir],
            ['data', 'App data', info?.data_dir],
            ['crashes', 'Crash reports', info?.crash_dir],
          ] as const
        ).map(([kind, label, path]) => (
          <Row
            key={kind}
            label={label}
            description={
              <span className="path" title={path}>
                {path ?? '—'}
              </span>
            }
          >
            {() => (
              <Button
                size="sm"
                variant="secondary"
                icon={FolderOpen}
                onClick={() => void open(kind)}
              >
                Open
              </Button>
            )}
          </Row>
        ))}
      </Group>
      <Group title="Open-source licenses">
        <ul className="licenses">
          {LICENSES.map(([name, lic]) => (
            <li key={name}>
              <span>{name}</span>
              <span className="subtle">{lic}</span>
            </li>
          ))}
        </ul>
      </Group>
    </>
  );
}

// ---------------------------------------------------------------- screen

export function Settings({ section }: { section: string | null }) {
  const saved = useStore(settingsStore);
  // Unsaved edits only; without edits the form always shows the stored settings, so an external
  // save (tray, another window) is picked up automatically.
  const [edits, setEdits] = useState<AppSettings | null>(null);
  const draft = edits ?? saved;
  const [serverErrors, setServerErrors] = useState<FieldErrors>({});
  const [saving, setSaving] = useState(false);
  const active = SECTIONS.find((x) => x.id === section)?.id ?? 'video';

  const clientErrors = useMemo(() => (draft ? validateSettings(draft) : {}), [draft]);
  const errors = useMemo(
    () => ({ ...serverErrors, ...clientErrors }),
    [serverErrors, clientErrors],
  );
  const dirty = Boolean(draft && saved && JSON.stringify(draft) !== JSON.stringify(saved));
  const errorCount = Object.keys(clientErrors).length;

  const patch: Patch = (fn) => {
    setServerErrors({});
    setEdits((d) => {
      const base = d ?? saved;
      return base ? fn(base) : d;
    });
  };

  const save = async () => {
    if (!draft) return;
    setSaving(true);
    try {
      const result = await api.saveSettings(draft);
      settingsStore.set(result);
      setEdits(null);
      pushToast({ level: 'success', title: 'Settings saved', body: 'Changes apply right away.' });
    } catch (err) {
      if (isCommandError(err, 'validation_failed')) {
        setServerErrors(Object.fromEntries(err.fields.map((f) => [f.field, f.message])));
      }
      toastError('Settings not saved', err);
    } finally {
      setSaving(false);
    }
  };

  const sectionErrors = (id: string) =>
    Object.keys(errors).filter((k) =>
      k.startsWith(id === 'uploads' ? 'upload.' : id === 'replay' ? 'replay.' : `${id}.`),
    ).length;

  return (
    <div className="page page--settings">
      <div className="page__head">
        <h1 className="page__title display">Settings</h1>
      </div>
      <div className="settings">
        <nav className="settings__nav" aria-label="Settings sections">
          <ul>
            {SECTIONS.map((sec) => {
              const Icon = sec.icon;
              const count = sectionErrors(sec.id);
              return (
                <li key={sec.id}>
                  <a
                    href={`#/settings/${sec.id}`}
                    className={cx('settings__link', active === sec.id && 'is-active')}
                    aria-current={active === sec.id ? 'page' : undefined}
                  >
                    <Icon size={16} aria-hidden />
                    {sec.label}
                    {count > 0 && (
                      <span className="settings__err" aria-label={`${count} invalid`}>
                        {count}
                      </span>
                    )}
                  </a>
                </li>
              );
            })}
          </ul>
        </nav>

        <div className="settings__body" aria-label={SECTIONS.find((x) => x.id === active)?.label}>
          {!draft ? (
            <div className="center-fill">
              <Spinner label="Loading settings" />
            </div>
          ) : (
            <>
              {active === 'video' && <VideoSection s={draft} patch={patch} errors={errors} />}
              {active === 'audio' && <AudioSection s={draft} patch={patch} errors={errors} />}
              {active === 'replay' && <ReplaySection s={draft} patch={patch} errors={errors} />}
              {active === 'clips' && <ClipsSection s={draft} patch={patch} errors={errors} />}
              {active === 'uploads' && <UploadsSection s={draft} patch={patch} errors={errors} />}
              {active === 'hotkeys' && <HotkeysSection s={draft} patch={patch} errors={errors} />}
              {active === 'account' && <AccountSection />}
              {active === 'about' && <AboutSection />}
            </>
          )}
        </div>
      </div>

      {dirty && (
        <div className="savebar" role="region" aria-label="Unsaved changes">
          <span className="savebar__dot" aria-hidden />
          <span className="savebar__text">
            {errorCount > 0
              ? `Fix ${errorCount} invalid value${errorCount === 1 ? '' : 's'} to save`
              : 'You have unsaved changes'}
          </span>
          <Button
            variant="ghost"
            icon={RotateCcw}
            onClick={() => {
              setEdits(null);
              setServerErrors({});
            }}
          >
            Discard
          </Button>
          <Button
            variant="primary"
            icon={Save}
            busy={saving}
            disabled={errorCount > 0}
            onClick={save}
          >
            Save changes
          </Button>
        </div>
      )}
    </div>
  );
}
