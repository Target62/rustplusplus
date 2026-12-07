/** SEC-305: decoding `AdminClipItem.file_audio_check` (T2.32 contract, golden fixtures). */
import { describe, expect, it } from 'vitest';
import itemJson from '../__fixtures__/admin/admin_clip_item.json';
import understated from '../__fixtures__/contracts/api/admin_clip_item_file_audio_understated.json';
import checkedUnderstated from '../__fixtures__/contracts/api/file_audio_check_checked_understated.json';
import checkedClean from '../__fixtures__/contracts/api/file_audio_check_checked_clean.json';
import checkedUnrecognised from '../__fixtures__/contracts/api/file_audio_check_checked_unrecognised.json';
import beyond from '../__fixtures__/contracts/api/file_audio_check_beyond_scan_limit.json';
import { decodeAdminClipItem, decodeFileAudioCheck } from '../decoders';
import { FILE_AUDIO_CHECK_OUTCOMES } from '../contracts';

describe('decodeFileAudioCheck', () => {
  it('decodes the golden checks', () => {
    expect(decodeFileAudioCheck(checkedUnderstated)).toEqual(checkedUnderstated);
    expect(decodeFileAudioCheck(checkedClean)).toMatchObject({
      outcome: 'checked',
      contains_private_audio: false,
      declared_understates: false,
    });
    expect(decodeFileAudioCheck(checkedUnrecognised)).toMatchObject({ unrecognised_tracks: 1 });
    expect(decodeFileAudioCheck(beyond)).toMatchObject({
      outcome: 'beyond_scan_limit',
      declared_understates: false,
    });
  });

  it.each(FILE_AUDIO_CHECK_OUTCOMES)('outcome %s is accepted', (outcome) => {
    expect(decodeFileAudioCheck({ outcome }).outcome).toBe(outcome);
  });

  it('an unknown outcome decodes to unknown and does not throw', () => {
    expect(decodeFileAudioCheck({ outcome: 'from_the_future' }).outcome).toBe('unknown');
  });

  it('an absent outcome decodes to unknown', () => {
    expect(decodeFileAudioCheck({}).outcome).toBe('unknown');
  });

  it('missing optional fields take the contract defaults', () => {
    expect(decodeFileAudioCheck({ outcome: 'no_moov' })).toEqual({
      outcome: 'no_moov',
      contains_private_audio: null,
      declared_understates: false,
      unrecognised_tracks: 0,
    });
    expect(
      decodeFileAudioCheck({ outcome: 'truncated', contains_private_audio: null }),
    ).toMatchObject({ contains_private_audio: null });
  });

  it('a wrong type is still a decode error', () => {
    expect(() => decodeFileAudioCheck({ outcome: 3 })).toThrow();
    expect(() => decodeFileAudioCheck({ outcome: 'checked', unrecognised_tracks: 'x' })).toThrow();
  });
});

describe('decodeAdminClipItem.file_audio_check', () => {
  it('is absent on older backends (not checked)', () => {
    expect(decodeAdminClipItem(itemJson).file_audio_check).toBeUndefined();
  });

  it('decodes the golden understated item, effective flag set', () => {
    const i = decodeAdminClipItem(understated);
    expect(i.file_audio_check?.declared_understates).toBe(true);
    expect(i.contains_private_audio).toBe(true);
  });

  it('null is treated as not checked', () => {
    const i = decodeAdminClipItem({ ...itemJson, file_audio_check: null });
    expect(i.file_audio_check).toBeNull();
  });
});
