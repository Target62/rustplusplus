/**
 * Client-side mirror of `src-tauri/src/settings_store.rs::validate`. The core re-validates on
 * save and its `validation_failed` field errors are merged into the same map, so the UI can
 * mark fields before the round-trip without ever being the authority.
 */
import type { AppSettings } from './contracts';

export const LIMITS = {
  fps: [30, 240],
  fitWidth: [640, 7680],
  fitHeight: [360, 4320],
  bitrateKbps: [2_000, 150_000],
  vbrMaxKbps: 150_000,
  qpMax: 51,
  keyframeMs: [250, 10_000],
  volumeMax: 2,
  audioBitrate: [64, 320],
  sampleRates: [44_100, 48_000],
  bufferSeconds: [10, 600],
  bufferMemoryMb: [256, 16_384],
  preRollMsMax: 60_000,
  postRollMsMax: 30_000,
  manualClipSeconds: [5, 300],
  uploadKbps: [256, 1_000_000],
  inMatchUploadKbps: [128, 1_000_000],
  monitorIndexMax: 15,
} as const;

export type FieldErrors = Readonly<Record<string, string>>;

const MODIFIERS = new Set([
  'ctrl',
  'control',
  'alt',
  'option',
  'shift',
  'super',
  'cmd',
  'command',
  'cmdorctrl',
  'commandorcontrol',
  'meta',
]);

const NAMED_KEYS = new Set([
  'space',
  'tab',
  'enter',
  'escape',
  'esc',
  'backspace',
  'delete',
  'insert',
  'home',
  'end',
  'pageup',
  'pagedown',
  'up',
  'down',
  'left',
  'right',
  'arrowup',
  'arrowdown',
  'arrowleft',
  'arrowright',
  'printscreen',
  'scrolllock',
  'pause',
  'numlock',
  'backquote',
  'minus',
  'equal',
  'bracketleft',
  'bracketright',
  'backslash',
  'semicolon',
  'quote',
  'comma',
  'period',
  'slash',
]);

/** Accepts accelerators such as `Alt+F10`, `Ctrl+Shift+S`, `F9`, `Alt+Numpad5`. */
export function isValidAccelerator(accel: string): boolean {
  const parts = accel.split('+').map((p) => p.trim().toLowerCase());
  if (parts.length === 0 || parts.some((p) => p === '')) return false;
  const key = parts[parts.length - 1] ?? '';
  const mods = parts.slice(0, -1);
  if (mods.some((m) => !MODIFIERS.has(m))) return false;
  if (new Set(mods).size !== mods.length) return false;
  return (
    /^[a-z0-9]$/.test(key) ||
    /^(key[a-z]|digit[0-9])$/.test(key) ||
    /^f([1-9]|1[0-9]|2[0-4])$/.test(key) ||
    /^numpad[0-9]$/.test(key) ||
    NAMED_KEYS.has(key)
  );
}

export function normalizeAccelerator(accel: string): string {
  return accel
    .split('+')
    .map((p) => p.trim().toLowerCase())
    .join('+');
}

function isExeName(name: string): boolean {
  const t = name.trim();
  return t.length > 4 && t.toLowerCase().endsWith('.exe') && !/[/\\:]/.test(t);
}

/**
 * SEC-206 / SEC-210, mirror of `settings_store::clips_dir_problem` (the core re-checks, and
 * also refuses the profile folder itself and network drives): a full local path `X:\…`
 * (dev hosts: `/…`), no UNC/device paths, no `..`, not a whole drive.
 */
export function clipsDirProblem(p: string): string | null {
  if (/^[\\/]{2}/.test(p) || p.startsWith('\\??\\')) {
    return 'The clips folder must be on a local drive (network and device paths are not allowed).';
  }
  const drive = /^[A-Za-z]:[\\/]/.test(p);
  if (!drive && !p.startsWith('/')) {
    return 'The clips folder must be a full path starting with a drive letter.';
  }
  const parts = (drive ? p.slice(3) : p).split(/[\\/]/).filter((x) => x !== '');
  if (parts.includes('..')) return "The clips folder must not contain '..'.";
  if (parts.length === 0) return 'Choose a folder, not a whole drive.';
  return null;
}

export function validateSettings(s: AppSettings): FieldErrors {
  const e: Record<string, string> = {};
  const range = (field: string, v: number, [lo, hi]: readonly [number, number], unit: string) => {
    if (!Number.isFinite(v) || v < lo || v > hi)
      e[field] = `Must be between ${lo} and ${hi}${unit}.`;
  };

  // Video
  range('video.fps', s.video.fps, LIMITS.fps, ' fps');
  if (s.video.resolution.type === 'fit') {
    range('video.resolution.width', s.video.resolution.width, LIMITS.fitWidth, ' px');
    range('video.resolution.height', s.video.resolution.height, LIMITS.fitHeight, ' px');
  }
  const rc = s.video.rate_control;
  if (rc.type === 'cbr') range('video.rate_control.kbps', rc.kbps, LIMITS.bitrateKbps, ' kbps');
  if (rc.type === 'vbr') {
    range('video.rate_control.target_kbps', rc.target_kbps, LIMITS.bitrateKbps, ' kbps');
    if (rc.max_kbps < rc.target_kbps) {
      e['video.rate_control.max_kbps'] = 'Peak bitrate must be at least the target bitrate.';
    } else if (rc.max_kbps > LIMITS.vbrMaxKbps) {
      e['video.rate_control.max_kbps'] = `Must be at most ${LIMITS.vbrMaxKbps} kbps.`;
    }
  }
  if (rc.type === 'cqp' && (rc.qp < 0 || rc.qp > LIMITS.qpMax || !Number.isInteger(rc.qp))) {
    e['video.rate_control.qp'] = `Must be between 0 and ${LIMITS.qpMax}.`;
  }
  range('video.keyframe_interval_ms', s.video.keyframe_interval_ms, LIMITS.keyframeMs, ' ms');
  const target = s.video.capture_target;
  if (target.type === 'game_window' && !isExeName(target.exe_name)) {
    e['video.capture_target.exe_name'] = 'Enter an executable name such as RustClient.exe.';
  }
  if (target.type === 'monitor' && target.index > LIMITS.monitorIndexMax) {
    e['video.capture_target.index'] = 'Unknown monitor.';
  }

  // Audio
  for (const name of ['game', 'voice', 'microphone'] as const) {
    const src = s.audio[name];
    if (!Number.isFinite(src.volume) || src.volume < 0 || src.volume > LIMITS.volumeMax) {
      e[`audio.${name}.volume`] = 'Volume must be between 0% and 200%.';
    }
  }
  if (s.audio.voice.enabled && s.audio.voice_process_names.length === 0) {
    e['audio.voice_process_names'] =
      'Add at least one voice app (e.g. Discord.exe) or turn voice capture off.';
  } else if (s.audio.voice_process_names.some((n) => !isExeName(n))) {
    e['audio.voice_process_names'] =
      'Each voice app must be an executable name such as Discord.exe.';
  }
  if (!(LIMITS.sampleRates as readonly number[]).includes(s.audio.sample_rate)) {
    e['audio.sample_rate'] = 'Sample rate must be 44.1 kHz or 48 kHz.';
  }
  range('audio.bitrate_kbps', s.audio.bitrate_kbps, LIMITS.audioBitrate, ' kbps');

  // Replay
  range('replay.buffer_seconds', s.replay.buffer_seconds, LIMITS.bufferSeconds, ' s');
  range('replay.max_memory_mb', s.replay.max_memory_mb, LIMITS.bufferMemoryMb, ' MB');

  // Clips
  if (!Number.isFinite(s.clips.min_score) || s.clips.min_score < 0 || s.clips.min_score > 100) {
    e['clips.min_score'] = 'Must be between 0 and 100.';
  }
  if (s.clips.pre_roll_ms > LIMITS.preRollMsMax) e['clips.pre_roll_ms'] = 'Must be at most 60 s.';
  if (s.clips.post_roll_ms > LIMITS.postRollMsMax)
    e['clips.post_roll_ms'] = 'Must be at most 30 s.';
  range('clips.manual_clip_seconds', s.clips.manual_clip_seconds, LIMITS.manualClipSeconds, ' s');
  if (!e['clips.manual_clip_seconds'] && s.clips.manual_clip_seconds > s.replay.buffer_seconds) {
    e['clips.manual_clip_seconds'] = 'Cannot be longer than the replay buffer.';
  }
  if (s.clips.output_dir !== null) {
    const problem = s.clips.output_dir.trim() === '' ? null : clipsDirProblem(s.clips.output_dir);
    if (s.clips.output_dir.trim() === '') {
      e['clips.output_dir'] = 'Choose an absolute folder path.';
    } else if (problem !== null) {
      e['clips.output_dir'] = problem;
    }
  }

  // Uploads
  if (s.upload.max_upload_kbps !== 0) {
    range(
      'upload.max_upload_kbps',
      s.upload.max_upload_kbps,
      LIMITS.uploadKbps,
      ' kbps (or 0 for unlimited)',
    );
  }
  range(
    'upload.in_match_max_upload_kbps',
    s.upload.in_match_max_upload_kbps,
    LIMITS.inMatchUploadKbps,
    ' kbps',
  );

  // Hotkeys
  const saveOk = isValidAccelerator(s.hotkeys.save_clip);
  const toggleOk = isValidAccelerator(s.hotkeys.toggle_buffer);
  if (!saveOk) e['hotkeys.save_clip'] = 'Not a valid shortcut.';
  if (!toggleOk) e['hotkeys.toggle_buffer'] = 'Not a valid shortcut.';
  if (
    saveOk &&
    toggleOk &&
    normalizeAccelerator(s.hotkeys.save_clip) === normalizeAccelerator(s.hotkeys.toggle_buffer)
  ) {
    e['hotkeys.toggle_buffer'] = 'Must differ from the save-clip shortcut.';
  }

  return e;
}
