import { describe, expect, it } from 'vitest';
import type { UploadDetail, UploadStatus } from './contracts';
import { formatTime } from './format';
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
    next_retry_at: null,
    limit_bytes: null,
    tier: null,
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
    // Capacity wait exhausted: still a wait, with the retry timing when known. (F-59: the
    // queue reports its scheduled retry as `next_retry_at`.)
    const later = describeUpload(
      failed('busy (reason: upload_capacity)', true),
      detail({
        reason: 'upload_capacity',
        retryable: true,
        retry_after_at: NOW + 10 * 60_000,
        next_retry_at: NOW + 10 * 60_000,
      }),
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
        next_retry_at: NOW + 3 * 3_600_000 + 1_000,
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
});

describe('describeUpload: limit, tier and the next retry (F-59)', () => {
  const at = formatTime;

  it('names the typed limit and tier the server sent, not a parsed guess', () => {
    const issue = describeUpload(
      failed('quota (reason: quota_exceeded)'),
      detail({
        reason: 'quota_exceeded',
        http_status: 413,
        limit_bytes: 50 * 1024 ** 3,
        tier: 'rostered',
      }),
      NOW,
    );
    expect(issue?.message).toBe(
      'Your CSL Capture cloud storage is full (50.0 GB on the rostered tier). Free up space in ' +
        'your cloud library, then retry.',
    );
    // The tier is shown as sent, whatever it is; no tier means no tier text.
    expect(
      describeUpload(
        failed('x (reason: quota_exceeded)'),
        detail({ reason: 'quota_exceeded', limit_bytes: 5 * 1024 ** 3, tier: 'some_new_tier' }),
        NOW,
      )?.message,
    ).toContain('(5.0 GB on the some_new_tier tier)');
    expect(
      describeUpload(
        failed('x (reason: quota_exceeded)'),
        detail({ reason: 'quota_exceeded', limit_bytes: 5 * 1024 ** 3 }),
        NOW,
      )?.message,
    ).toContain('storage is full (5.0 GB).');
  });

  it('daily cap: the time the queue retries, and an honest message when it will not', () => {
    const next = NOW + 2 * 3_600_000 + 5 * 60_000;
    const scheduled = describeUpload(
      failed('cap (reason: daily_upload_cap)', true),
      detail({
        reason: 'daily_upload_cap',
        http_status: 429,
        retryable: true,
        retry_after_at: next - 1_000,
        next_retry_at: next,
        limit_bytes: 5 * 1024 ** 3,
        tier: 'player',
      }),
      NOW,
    );
    expect(scheduled?.label).toBe('Daily limit reached');
    expect(scheduled?.message).toBe(
      `You hit today's upload limit (5.0 GB per 24 h on the player tier). It retries ` +
        `automatically at ${at(next)}.`,
    );
    // Automatic retries used up: no promise of an automatic retry.
    const exhausted = describeUpload(
      failed('cap (reason: daily_upload_cap)', true),
      detail({
        reason: 'daily_upload_cap',
        retryable: true,
        retry_after_at: next,
        limit_bytes: 5 * 1024 ** 3,
        tier: 'player',
      }),
      NOW,
    );
    expect(exhausted?.message).not.toContain('automatically');
    expect(exhausted?.message).toContain(`Retry it at ${at(next)}.`);
    expect(exhausted?.canRetry).toBe(true);
    expect(
      describeUpload(
        failed('cap (reason: daily_upload_cap)', true),
        detail({ reason: 'daily_upload_cap', retryable: true }),
        NOW,
      )?.message,
    ).toBe("You hit today's upload limit. Retry it later.");
  });

  it('a capacity wait shows when the queue tries again', () => {
    const issue = describeUpload(
      { type: 'queued' },
      detail({ waiting_for_capacity: true, next_retry_at: NOW + 4 * 60_000 }),
      NOW,
    );
    expect(issue?.message).toContain('Next try in 4 minutes.');
    // A failed capacity wait with nothing scheduled is not shown as waiting.
    const stopped = describeUpload(
      failed('busy (reason: upload_capacity)', true),
      detail({ reason: 'upload_capacity', retryable: true }),
      NOW,
    );
    expect(stopped).toMatchObject({ kind: 'capacity', waiting: false, tone: 'warn' });
    expect(stopped?.message).not.toContain('automatically');
    expect(stopped?.message).toContain('Retry it later.');
  });

  it('plain failures say when they retry, or that retries are used up', () => {
    const next = NOW + 90_000;
    expect(
      describeUpload(failed('reset', true), detail({ retryable: true, next_retry_at: next }), NOW)
        ?.message,
    ).toBe(
      'The connection or the server had a problem. CSL Capture retries automatically in 2 minutes.',
    );
    const used = describeUpload(failed('reset', true), detail({ retryable: true }), NOW);
    expect(used?.message).toContain('Automatic retries are used up');
    expect(used?.canRetry).toBe(true);
    // Unknown reasons: the same rule.
    expect(
      describeUpload(
        failed('x (reason: brand_new)', true),
        detail({ reason: 'brand_new', retryable: true }),
        NOW,
      )?.message,
    ).toBe('CSL Capture cloud refused this upload.');
  });
});

describe('describeUpload: uploads of another account (SEC-302)', () => {
  const paused: UploadStatus = { type: 'paused' };

  it('says a held upload belongs to another account and offers no resume', () => {
    for (const status of [paused, failed('backend: unauthorized', true)]) {
      const issue = describeUpload(status, detail({ reason: 'other_account' }), NOW);
      expect(issue?.kind).toBe('other_account');
      expect(issue?.label).toBe('Another account');
      expect(issue?.message).toMatch(/queued while another account was signed in/);
      expect(issue?.message).toMatch(/will not upload to your account/);
      expect(issue?.canRetry).toBe(false);
      expect(issue?.waiting).toBe(false);
    }
  });

  it('lets the player resume an upload of an older build whose account is unknown', () => {
    const issue = describeUpload(paused, detail({ reason: 'owner_unknown' }), NOW);
    expect(issue?.kind).toBe('owner_unknown');
    expect(issue?.canRetry).toBe(true);
    expect(issue?.label).toBe('Confirm account');
    expect(issue?.message).toMatch(/queued before accounts were tracked/);
    expect(issue?.message).toMatch(/Resume it to confirm that it goes to your account/);
  });

  it('keeps a plain pause without a note', () => {
    expect(describeUpload(paused, detail({}), NOW)).toBeNull();
    expect(describeUpload(paused, undefined, NOW)).toBeNull();
  });
});

describe('retryWhen', () => {
  it('phrases near, same-day and later times', () => {
    expect(retryWhen(NOW + 20_000, NOW)).toBe('shortly');
    expect(retryWhen(NOW + 5 * 60_000, NOW)).toBe('in 5 minutes');
    expect(retryWhen(NOW + 2 * 3_600_000, NOW)).toMatch(/^at /);
    expect(retryWhen(NOW + 30 * 3_600_000, NOW)).toMatch(/^on /);
  });
});
