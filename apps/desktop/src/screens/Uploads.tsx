import { CloudUpload, Gauge, Pause, Play, RotateCcw, Unplug, X } from 'lucide-react';
import { useState } from 'react';
import { AdoptUploadDialog } from '../components/AdoptUploadDialog';
import { ClipThumb } from '../components/ClipCard';
import { UploadIndicator, UploadNote } from '../components/clipBits';
import {
  Badge,
  Card,
  CardHeader,
  EmptyState,
  IconButton,
  ProgressBar,
  Select,
  cx,
} from '../components/ui';
import { api } from '../lib/api';
import type { AppStatus, ClipMetadata, ClipQuery } from '../lib/contracts';
import { formatBytes, formatEta, formatKbps, formatRate, formatRelative } from '../lib/format';
import { describeUpload, type UploadIssue } from '../lib/uploadIssue';
import {
  bumpLibrary,
  settingsStore,
  statusStore,
  toastError,
  uploadDetailStore,
  uploadProgressStore,
  type TrackedUpload,
} from '../state/app';
import { useStore } from '../state/store';
import { useClipQuery } from '../state/useClips';

const ALL: ClipQuery = {
  search: null,
  favorites_only: false,
  match_only: false,
  min_score: null,
  sort: 'newest',
  limit: 500,
  offset: 0,
};

export const BANDWIDTH_OPTIONS = [0, 1_000, 2_000, 5_000, 10_000, 25_000, 50_000, 100_000] as const;

const ACTIVE = new Set(['uploading', 'queued', 'paused', 'failed']);

function BandwidthControl() {
  const settings = useStore(settingsStore);
  const [saving, setSaving] = useState(false);
  if (!settings) return null;
  const current = settings.upload.max_upload_kbps;
  const options = (BANDWIDTH_OPTIONS as readonly number[]).includes(current)
    ? BANDWIDTH_OPTIONS
    : [...BANDWIDTH_OPTIONS, current].sort((a, b) => a - b);
  return (
    <div className="bandwidth">
      <Gauge size={16} aria-hidden className="subtle" />
      <label htmlFor="bw" className="bandwidth__label">
        Upload limit
      </label>
      <Select
        id="bw"
        className="select--compact"
        value={String(current)}
        disabled={saving}
        onChange={async (e) => {
          setSaving(true);
          try {
            const saved = await api.saveSettings({
              ...settings,
              upload: { ...settings.upload, max_upload_kbps: Number(e.target.value) },
            });
            settingsStore.set(saved);
          } catch (err) {
            toastError('Limit not saved', err);
          } finally {
            setSaving(false);
          }
        }}
      >
        {options.map((kbps) => (
          <option key={kbps} value={kbps}>
            {formatKbps(kbps)}
          </option>
        ))}
      </Select>
      {settings.upload.throttle_during_match && (
        <span className="subtle bandwidth__note">
          {formatKbps(settings.upload.in_match_max_upload_kbps)} during matches ·{' '}
          <a href="#/settings/uploads">Change</a>
        </span>
      )}
    </div>
  );
}

const selectSignedIn = (s: AppStatus | null) => s?.signed_in ?? false;

/** Uploads the server will never accept: no retry, no queue entry to cancel. */
function isRejected(issue: UploadIssue | null): boolean {
  return issue?.kind === 'quarantined' || issue?.kind === 'not_mp4';
}

function UploadRow({
  clip,
  live,
  issue,
}: {
  clip: ClipMetadata;
  live: TrackedUpload | undefined;
  issue: UploadIssue | null;
}) {
  const [busy, setBusy] = useState(false);
  const [adopting, setAdopting] = useState(false);
  const signedIn = useStore(statusStore, selectSignedIn);
  // SEC-315: an upload of an older build resumes only after the player confirms the account.
  const needsOwner = issue?.kind === 'owner_unknown';
  const u = clip.upload;
  const waiting = issue?.waiting === true;
  const canRetry = issue ? issue.canRetry && (issue.kind !== 'signed_out' || signedIn) : true;
  const sent = live?.bytes_total ? live.bytes_sent : u.type === 'uploading' ? u.bytes_sent : 0;
  const total = live?.bytes_total
    ? live.bytes_total
    : u.type === 'uploading'
      ? u.bytes_total
      : clip.size_bytes;
  const rate = live?.bytes_per_sec ?? 0;
  const act = async (fn: () => Promise<unknown>, fail: string) => {
    setBusy(true);
    try {
      await fn();
      bumpLibrary();
    } catch (err) {
      toastError(fail, err);
    } finally {
      setBusy(false);
    }
  };
  return (
    <li className={cx('upload-row', `upload-row--${u.type}`)}>
      <a
        href={`#/clips/${clip.id}`}
        className="upload-row__thumb"
        aria-label={`Open ${clip.title}`}
      >
        <ClipThumb clip={clip} />
      </a>
      <div className="upload-row__main">
        <div className="upload-row__head">
          <p className="upload-row__title" title={clip.title}>
            {clip.title}
          </p>
          <UploadIndicator status={u} issue={issue} />
        </div>
        {u.type === 'uploaded' ? (
          <p className="upload-row__meta subtle">
            {formatBytes(clip.size_bytes)} · uploaded {formatRelative(u.uploaded_at)}
          </p>
        ) : isRejected(issue) && issue ? (
          // Nothing is in flight: no progress bar, just what happened and why.
          <>
            <p className="upload-row__meta subtle tabular">
              {formatBytes(clip.size_bytes)} · not in CSL Capture cloud
            </p>
            <UploadNote issue={issue} />
          </>
        ) : (
          <>
            <ProgressBar
              label={`Upload progress for ${clip.title}`}
              value={total > 0 ? sent / total : 0}
              tone={
                waiting || u.type === 'paused' ? 'muted' : u.type === 'failed' ? 'danger' : 'accent'
              }
            />
            <p className="upload-row__meta subtle tabular">
              {formatBytes(sent)} of {formatBytes(total)}
              {u.type === 'uploading' && !waiting && rate > 0 && (
                <>
                  {' · '}
                  {formatRate(rate)} · {formatEta(total - sent, rate)}
                </>
              )}
              {waiting
                ? ' · waiting for upload capacity'
                : u.type === 'queued' && ' · waiting for a slot'}
              {u.type === 'paused' && ' · paused'}
            </p>
            {issue && <UploadNote issue={issue} />}
          </>
        )}
      </div>
      <div className="upload-row__actions">
        {(u.type === 'uploading' || u.type === 'queued') && (
          <IconButton
            icon={Pause}
            label="Pause upload"
            disabled={busy}
            onClick={() => void act(() => api.pauseUpload(clip.id), 'Could not pause')}
          />
        )}
        {u.type === 'paused' && (
          <IconButton
            icon={Play}
            label={
              issue?.kind === 'other_account'
                ? 'Resume upload (not available: queued by another account)'
                : 'Resume upload'
            }
            disabled={busy || !canRetry}
            onClick={() =>
              needsOwner
                ? setAdopting(true)
                : void act(() => api.uploadClip(clip.id), 'Could not resume')
            }
          />
        )}
        {u.type === 'failed' && (
          <IconButton
            icon={RotateCcw}
            label={
              issue && !issue.canRetry
                ? 'Retry upload (not available: will not be retried)'
                : 'Retry upload'
            }
            disabled={busy || !canRetry}
            onClick={() =>
              needsOwner
                ? setAdopting(true)
                : void act(() => api.uploadClip(clip.id), 'Could not retry')
            }
          />
        )}
        {u.type !== 'uploaded' && !isRejected(issue) && (
          <IconButton
            icon={X}
            label="Cancel upload"
            disabled={busy}
            onClick={() => void act(() => api.cancelUpload(clip.id), 'Could not cancel')}
          />
        )}
      </div>
      {needsOwner && (
        <AdoptUploadDialog clip={clip} open={adopting} onClose={() => setAdopting(false)} />
      )}
    </li>
  );
}

export function Uploads() {
  const { data } = useClipQuery(ALL);
  const progress = useStore(uploadProgressStore);
  const details = useStore(uploadDetailStore);
  const status = useStore(statusStore);
  const clips = data?.items ?? [];
  const issues = new Map(clips.map((c) => [c.id, describeUpload(c.upload, details[c.id])]));
  const issueOf = (c: ClipMetadata) => issues.get(c.id) ?? null;
  const rejected = clips.filter((c) => isRejected(issueOf(c)));
  const active = clips.filter((c) => ACTIVE.has(c.upload.type) && !isRejected(issueOf(c)));
  const waitingCount = active.filter((c) => issueOf(c)?.waiting).length;
  const done = clips
    .filter(
      (c): c is ClipMetadata & { upload: { type: 'uploaded'; uploaded_at: number } } =>
        c.upload.type === 'uploaded',
    )
    .sort((a, b) => b.upload.uploaded_at - a.upload.uploaded_at)
    .slice(0, 12);
  const uploading = active.filter((c) => c.upload.type === 'uploading').length;
  const queued = active.filter((c) => c.upload.type === 'queued').length;

  return (
    <div className="page page--uploads">
      <div className="page__head">
        <div>
          <h1 className="page__title display">Uploads</h1>
          <p className="page__sub">
            {uploading} uploading · {queued} queued
            {waitingCount > 0 && ` · ${waitingCount} waiting for capacity`}
          </p>
        </div>
        <BandwidthControl />
      </div>

      {status && !status.signed_in && (
        <div className="inline-note inline-note--warn" role="status">
          <Unplug size={16} aria-hidden />
          <div>
            <p className="inline-note__title">Not connected to CSL Capture cloud</p>
            <p>
              Uploads start once you are logged in. Clips stay safe on this PC in the meantime.{' '}
              <a href="#/tournament">Login with Steam</a>
            </p>
          </div>
        </div>
      )}

      <div className="uploads-grid">
        <Card aria-labelledby="queue-title">
          <CardHeader
            id="queue-title"
            eyebrow="Queue"
            title="In progress"
            actions={<Badge tone={active.length ? 'accent' : 'neutral'}>{active.length}</Badge>}
          />
          {active.length === 0 ? (
            <EmptyState icon={CloudUpload} title="Nothing uploading" compact>
              Choose Upload on any clip, or turn on automatic uploads in Settings → Uploads.
            </EmptyState>
          ) : (
            <ul className="upload-list">
              {active.map((c) => (
                <UploadRow key={c.id} clip={c} live={progress[c.id]} issue={issueOf(c)} />
              ))}
            </ul>
          )}
        </Card>
        <Card aria-labelledby="done-title">
          {rejected.length > 0 && (
            <section className="upload-rejected" aria-labelledby="rejected-title">
              <CardHeader
                id="rejected-title"
                eyebrow="Needs attention"
                title="Rejected by CSL Capture cloud"
                actions={<Badge tone="danger">{rejected.length}</Badge>}
              />
              <ul className="upload-list">
                {rejected.map((c) => (
                  <UploadRow key={c.id} clip={c} live={undefined} issue={issueOf(c)} />
                ))}
              </ul>
            </section>
          )}
          <CardHeader id="done-title" eyebrow="History" title="Recently uploaded" />
          {done.length === 0 ? (
            <EmptyState icon={CloudUpload} title="No uploads yet" compact>
              Uploaded clips appear here and become available to CSL staff for highlight reels.
            </EmptyState>
          ) : (
            <ul className="upload-list upload-list--done">
              {done.map((c) => (
                <UploadRow key={c.id} clip={c} live={undefined} issue={null} />
              ))}
            </ul>
          )}
        </Card>
      </div>
    </div>
  );
}
