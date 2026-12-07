import { describe, expect, it } from 'vitest';
import defaults from './__fixtures__/app_settings.default.json';
import commandErrors from './__fixtures__/command_errors.json';
import type { AppSettings, CommandErrorBody } from './contracts';
import { isValidAccelerator, validateSettings } from './settingsValidation';

const base = () => structuredClone(defaults) as unknown as AppSettings;

describe('validateSettings (mirrors settings_store::validate in Rust)', () => {
  it('accepts AppSettings::default()', () => {
    expect(validateSettings(base())).toEqual({});
  });

  it('uses the same field path and message as the Rust validator', () => {
    const s = base();
    s.video.fps = 500;
    const rust = (commandErrors as unknown as CommandErrorBody[]).find(
      (e) => e.code === 'validation_failed',
    );
    expect(rust?.fields?.[0]).toEqual({
      field: 'video.fps',
      message: validateSettings(s)['video.fps'],
    });
  });

  it('reports every invalid field at once', () => {
    const s = base();
    s.video.fps = 10;
    s.video.keyframe_interval_ms = 50;
    s.audio.game.volume = 3;
    s.replay.buffer_seconds = 5;
    s.clips.min_score = 101;
    expect(Object.keys(validateSettings(s)).sort()).toEqual(
      [
        'audio.game.volume',
        'clips.manual_clip_seconds',
        'clips.min_score',
        'replay.buffer_seconds',
        'video.fps',
        'video.keyframe_interval_ms',
      ].sort(),
    );
  });

  it('checks cross-field rules', () => {
    const s = base();
    s.video.rate_control = { type: 'vbr', target_kbps: 40_000, max_kbps: 20_000 };
    s.clips.manual_clip_seconds = 90;
    s.replay.buffer_seconds = 60;
    const e = validateSettings(s);
    expect(e['video.rate_control.max_kbps']).toBe(
      'Peak bitrate must be at least the target bitrate.',
    );
    expect(e['clips.manual_clip_seconds']).toBe('Cannot be longer than the replay buffer.');
  });

  it('rejects duplicate hotkeys regardless of case', () => {
    const s = base();
    s.hotkeys.toggle_buffer = 'alt+f10';
    expect(validateSettings(s)['hotkeys.toggle_buffer']).toBe(
      'Must differ from the save-clip shortcut.',
    );
  });

  it('requires an executable name for game capture and absolute output folders', () => {
    const s = base();
    s.video.capture_target = { type: 'game_window', exe_name: 'Rust' };
    s.clips.output_dir = 'clips';
    const e = validateSettings(s);
    expect(e['video.capture_target.exe_name']).toMatch(/RustClient\.exe/);
    expect(e['clips.output_dir']).toMatch(/full path starting with a drive letter/);
    s.clips.output_dir = 'D:\\Clips';
    expect(validateSettings(s)['clips.output_dir']).toBeUndefined();
  });

  it.each([
    '\\\\nas\\share\\clips',
    '//nas/share',
    '\\\\?\\C:\\clips',
    '\\\\.\\PhysicalDrive0',
    '\\??\\C:\\clips',
    'C:clips',
    '\\clips',
    'C:\\clips\\..\\Windows',
    'C:\\',
    '/',
  ])('refuses the clips folder %s (SEC-206)', (dir) => {
    const s = base();
    s.clips.output_dir = dir;
    expect(validateSettings(s)['clips.output_dir']).toBeDefined();
  });
});

describe('isValidAccelerator', () => {
  it.each(['Alt+F10', 'Ctrl+Shift+S', 'F9', 'Alt+Numpad5', 'Super+PageUp'])('accepts %s', (a) => {
    expect(isValidAccelerator(a)).toBe(true);
  });
  it.each(['', 'Alt+', 'Alt+Alt+F1', 'Hyper+F1', 'Ctrl+F25', 'Ctrl+Shift'])('rejects %j', (a) => {
    expect(isValidAccelerator(a)).toBe(false);
  });
});
