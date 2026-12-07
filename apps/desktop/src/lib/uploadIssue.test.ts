import { describe, expect, it } from 'vitest';
import type { UploadDetail, UploadStatus } from './contracts';
import { describeUpload, quotaFromError, reasonFromError, retryWhen } from './uploadIssue';

// Local noon, so "+2 h" is the same local day in any time zone.
const NOW = new Date(2026, 11, 7, 12, 0, 0).getTime();
const ID = '0193a5f0-0000-7005-8000-000000000003';

function detail(patch: Partial<UploadDetail>): UploadDetail {
  return {
    clip_id: ID,
    waiting_for_capacity: false,
    reason: null,
    http_status: null,
    retryable: false,
    retry_after_at: null,
    ...patch,
  };
}

const failed = (error: string, retryable = false): UploadStatus => ({
  type: 'failed',
  error,
  retryable,
});

describe('reasonFromError', () => {
  it('reads the last (reason: x) suffix the core writes', () => {
    expect(reasonFromError('backend: returned 400: bad (reason: not_mp4)')).toBe('not_mp4');
    expect(reasonFromError('a (reason: x) b (reason: quarantined)')).toBe('quarantined');
    expect(reasonFromError('Connection reset while uploading part 3')).toBeNull();
    expect(reasonFromError('broken (reason: )')).toBeNull();
    expect(reasonFromError('broken (reason: x')).toBeNull();
  });

  it('reads the quota limit from the server message when present', () => {
    expect(
      quotaFromError(
        'storage quota exceeded: 10 of 5368709120 bytes used (player tier); delete clips',
      ),
    ).toEqual({ limitBytes: 5368709120, tier: 'player' });
    expect(quotaFromError('nothing here')).toEqual({ limitBytes: null, tier: null });
  });
});

describe('describeUpload (F-35)', () => {
  it('says nothing beyond the status for ordinary states', () => {
    expect(describeUpload({ type: 'queued' }, undefined, NOW)).toBeNull();
    expect(describeUpload({ type: 'uploaded', uploaded_at: 1 }, undefined, NOW)).toBeNull();
    expect(describeUpload({ type: 'paused' }, detail({}), NOW)).toBeNull();
  });

  it('shows a capacity wait as waiting, not as a failure', () => {
    for (const status of [
      { type: 'queued' } as const,
      { type: 'uploading', bytes_sent: 0, bytes_total: 10 } as const,
    ]) {
      const issue = describeUpload(status, detail({ waiting_for_capacity: true }), NOW);
      expect(issue).toMatchObject({ kind: 'capacity', waiting: true, tone: 'info' });
      expect(issue?.label).toBe('Waiting for capacity');
      expect(issue?.message).toMatch(/^Waiting for upload capacity/);
    }
    // Capacity wait exhausted: still a wait, with the retry timing when known.
    const later = describeUpload(
      failed('busy (reason: upload_capacity)', true),
      detail({ reason: 'upload_capacity', retryable: true, retry_after_at: NOW + 10 * 60_000 }),
      NOW,
    );
    expect(later).toMatchObject({ kind: 'capacity', waiting: true, canRetry: true });
    expect(later?.message).toContain('Next try in 10 minutes.');
  });

  it('not_mp4: not a valid video, never retried', () => {
    const issue = describeUpload(failed('x (reason: not_mp4)'), undefined, NOW);
    expect(issue).toMatchObject({ kind: 'not_mp4', canRetry: false, tone: 'danger' });
    expect(issue?.message).toBe(
      "This file isn't a valid video, so CSL Capture cloud rejected it. It will not be retried.",
    );
  });

  it('quota_exceeded: storage full, names the limit when the server did', () => {
    const issue = describeUpload(
      failed(
        'backend returned 413: too_large: storage quota exceeded: 5 of 5368709120 bytes used ' +
          '(player tier); delete clips to free space (reason: quota_exceeded)',
      ),
      detail({ reason: 'quota_exceeded', http_status: 413 }),
      NOW,
    );
    expect(issue).toMatchObject({ kind: 'quota_exceeded', label: 'Storage full', canRetry: true });
    expect(issue?.message).toContain('storage is full (5.0 GB on the player tier)');
    const bare = describeUpload(failed('x (reason: quota_exceeded)'), undefined, NOW);
    expect(bare?.message).toContain('storage is full. Free up space');
  });

  it('daily_upload_cap: retries after the server-given time', () => {
    const issue = describeUpload(
      failed('daily upload limit reached: 1 of 21474836480 bytes (rostered tier)', true),
      detail({
        reason: 'daily_upload_cap',
        retryable: true,
        retry_after_at: NOW + 3 * 3_600_000,
      }),
      NOW,
    );
    expect(issue).toMatchObject({ kind: 'daily_upload_cap', waiting: false, tone: 'warn' });
    expect(issue?.message).toContain(
      "today's upload limit (20.0 GB per 24 h on the rostered tier)",
    );
    expect(issue?.message).toMatch(/retries automatically at \d/);
    const unknownTime = describeUpload(
      failed('x (reason: daily_upload_cap)', true),
      undefined,
      NOW,
    );
    expect(unknownTime?.message).toContain('retries automatically later');
  });

  it('quarantined (F-41): content did not match its fingerprint, never retried', () => {
    const issue = describeUpload(
      failed('clip quarantined by CSL Capture cloud: sha256_mismatch (reason: quarantined)'),
      undefined,
      NOW,
    );
    expect(issue).toMatchObject({
      kind: 'quarantined',
      label: 'Quarantined',
      canRetry: false,
      tone: 'danger',
    });
    expect(issue?.message).toContain("didn't match this clip's fingerprint");
    expect(issue?.message).toContain('It will not be retried.');
  });

  it('unknown reasons get a generic message with the raw reason in details', () => {
    const issue = describeUpload(failed('x (reason: brand_new)'), undefined, NOW);
    expect(issue).toMatchObject({
      kind: 'unknown_reason',
      label: 'Upload failed',
      canRetry: false,
    });
    expect(issue?.message).toBe('CSL Capture cloud refused this upload.');
    expect(issue?.details).toContain('reason: brand_new');
    // The detail's reason wins over the text.
    expect(
      describeUpload(failed('x', true), detail({ reason: 'later_thing', retryable: true }), NOW),
    ).toMatchObject({ kind: 'unknown_reason', canRetry: true });
  });

  it('a logged-out failure asks to log in again; plain failures keep the old retry rule', () => {
    expect(
      describeUpload(failed('backend: auth error: not signed in'), undefined, NOW),
    ).toMatchObject({ kind: 'signed_out', canRetry: true });
    expect(describeUpload(failed('reset', true), undefined, NOW)).toMatchObject({
      kind: 'failed',
      canRetry: true,
      details: 'reset',
    });
    expect(describeUpload(failed('file vanished', false), undefined, NOW)).toMatchObject({
      kind: 'failed',
      canRetry: false,
    });
  });

  it('retryWhen phrases near, same-day and later times', () => {
    expect(retryWhen(NOW + 20_000, NOW)).toBe('shortly');
    expect(retryWhen(NOW + 5 * 60_000, NOW)).toBe('in 5 minutes');
    expect(retryWhen(NOW + 2 * 3_600_000, NOW)).toMatch(/^at /);
    expect(retryWhen(NOW + 30 * 3_600_000, NOW)).toMatch(/^on /);
  });
});
