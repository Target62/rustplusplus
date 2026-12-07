import {
  ArrowLeft,
  BadgeCheck,
  CloudUpload,
  FolderSearch,
  Hand,
  Pencil,
  Star,
  Trash2,
  Trophy,
  X,
} from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { FormatBanner } from '../components/brand/FormatBanner';
import { AdoptUploadDialog } from '../components/AdoptUploadDialog';
import { Dialog } from '../components/Dialog';
import { KindChips, ScoreBadge, UploadIndicator, UploadNote } from '../components/clipBits';
import { PLAYER_SHORTCUTS, VideoPlayer, type PlayerMarker } from '../components/VideoPlayer';
import {
  Button,
  Card,
  EmptyState,
  IconButton,
  Kbd,
  ProgressBar,
  Spinner,
  cx,
} from '../components/ui';
import { api, assetUrl, isCommandError } from '../lib/api';
import type { AudioRole, ClipMetadata } from '../lib/contracts';
import {
  formatBytes,
  formatDateTime,
  formatDuration,
  formatLabel,
  isManual,
  kindLabel,
  trackVoiceNote,
  peakOffsetSeconds,
  hubLabel,
  uploadLabel,
} from '../lib/format';
import { forgetThumbnail } from '../lib/thumbnails';
import { describeUpload } from '../lib/uploadIssue';
import { back, navigate } from '../router';
import {
  bumpLibrary,
  libraryVersion,
  pushToast,
  toastError,
  uploadDetailStore,
  uploadProgressStore,
} from '../state/app';
import { useStore } from '../state/store';

const ROLE_LABEL: Record<AudioRole, string> = {
  mix: 'Mix',
  game: 'Game',
  voice: 'Voice chat',
  microphone: 'Microphone',
};

function TitleEditor({
  clip,
  onSaved,
}: {
  clip: ClipMetadata;
  onSaved: (c: ClipMetadata) => void;
}) {
  const [editing, setEditing] = useState(false);
  const [value, setValue] = useState(clip.title);
  const [error, setError] = useState<string | null>(null);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (editing) input.current?.select();
  }, [editing]);

  const submit = async (e?: { preventDefault: () => void }) => {
    e?.preventDefault();
    const title = value.trim();
    if (!title) {
      setError('Title cannot be empty.');
      return;
    }
    if (title === clip.title) {
      setEditing(false);
      return;
    }
    try {
      onSaved(await api.updateClip({ id: clip.id, title }));
      setEditing(false);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  if (!editing) {
    return (
      <div className="viewer__title-row">
        <h1 className="viewer__title">{clip.title}</h1>
        <IconButton
          icon={Pencil}
          label="Rename clip"
          size="sm"
          onClick={() => {
            setValue(clip.title);
            setEditing(true);
          }}
        />
      </div>
    );
  }
  return (
    <form className="viewer__title-form" onSubmit={submit}>
      <input
        ref={input}
        className={cx('input', 'input--title', error && 'is-invalid')}
        value={value}
        maxLength={120}
        aria-label="Clip title"
        aria-invalid={Boolean(error)}
        aria-describedby={error ? 'title-err' : undefined}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            e.stopPropagation();
            setEditing(false);
            setError(null);
          }
        }}
        onBlur={() => void submit()}
      />
      {error && (
        <p id="title-err" className="field__error" role="alert">
          {error}
        </p>
      )}
    </form>
  );
}

function TagEditor({ clip, onSaved }: { clip: ClipMetadata; onSaved: (c: ClipMetadata) => void }) {
  const [draft, setDraft] = useState('');
  const save = async (tags: string[]) => {
    try {
      onSaved(await api.updateClip({ id: clip.id, tags }));
    } catch (err) {
      toastError('Tags not saved', err);
    }
  };
  const add = () => {
    const t = draft.trim().toLowerCase().replace(/,$/, '');
    setDraft('');
    if (t && !clip.tags.includes(t)) void save([...clip.tags, t]);
  };
  return (
    <div className="tags">
      <ul className="tags__list" aria-label="Tags">
        {clip.tags.map((t) => (
          <li key={t} className="tag">
            #{t}
            <button
              type="button"
              className="tag__remove"
              aria-label={`Remove tag ${t}`}
              onClick={() => void save(clip.tags.filter((x) => x !== t))}
            >
              <X size={12} aria-hidden />
            </button>
          </li>
        ))}
      </ul>
      <input
        className="input input--sm tags__input"
        placeholder="Add tag…"
        aria-label="Add tag"
        value={draft}
        maxLength={32}
        onChange={(e) => setDraft(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' || e.key === ',') {
            e.preventDefault();
            add();
          }
        }}
      />
    </div>
  );
}

function Detail({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="detail">
      <dt>{label}</dt>
      <dd>{children}</dd>
    </div>
  );
}

const UPLOAD_BUTTON_LABEL: Record<ClipMetadata['upload']['type'], string> = {
  not_uploaded: 'Upload',
  queued: 'Queued',
  uploading: 'Uploading',
  paused: 'Resume upload',
  uploaded: 'Uploaded',
  failed: 'Retry upload',
};

export function ClipViewer({ id }: { id: string }) {
  const [clip, setClip] = useState<ClipMetadata | null>(null);
  const [missing, setMissing] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [adopting, setAdopting] = useState(false);
  const [deleteFile, setDeleteFile] = useState(true);
  const [busy, setBusy] = useState<string | null>(null);
  const version = useStore(libraryVersion);
  const progress = useStore(uploadProgressStore, (s) => s[id]);
  const uploadDetail = useStore(uploadDetailStore, (s) => s[id]);

  useEffect(() => {
    let alive = true;
    api.getClip(id).then(
      (c) => alive && setClip(c),
      (err: unknown) => {
        if (!alive) return;
        if (isCommandError(err, 'not_found')) setMissing(true);
        else toastError('Could not load clip', err);
      },
    );
    return () => {
      alive = false;
    };
  }, [id, version]);

  if (missing) {
    return (
      <div className="page">
        <EmptyState
          icon={Trash2}
          title="This clip is no longer in your library"
          actions={<Button onClick={() => navigate('/clips')}>Back to clips</Button>}
        >
          It may have been deleted from another window.
        </EmptyState>
      </div>
    );
  }
  if (!clip) {
    return (
      <div className="page center-fill">
        <Spinner label="Loading clip" />
      </div>
    );
  }

  const h = clip.highlight;
  const manual = isManual(clip);
  const peak = peakOffsetSeconds(clip);
  const markers: PlayerMarker[] =
    peak !== null && h ? [{ at: peak, label: h.kinds.map(kindLabel).join(' · ') || 'Peak' }] : [];
  const ctx = clip.match_context;
  const up = clip.upload;
  const live = progress && progress.bytes_total > 0 ? progress : null;
  const issue = describeUpload(up, uploadDetail);

  const run = async (key: string, fn: () => Promise<unknown>, failTitle: string) => {
    setBusy(key);
    try {
      await fn();
    } catch (err) {
      toastError(failTitle, err);
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="page page--viewer">
      <div className="viewer__head">
        <Button variant="ghost" size="sm" icon={ArrowLeft} onClick={() => back('/clips')}>
          Clips
        </Button>
      </div>

      <div className="viewer">
        <div className="viewer__main">
          {clip.local_path ? (
            <VideoPlayer
              key={clip.id}
              src={assetUrl(clip.local_path)}
              durationHint={clip.duration_ms / 1000}
              fps={clip.video.fps}
              markers={markers}
              label={clip.title}
            />
          ) : (
            <div className="player player--empty">
              <EmptyState icon={FolderSearch} title="No local file" compact>
                This clip only exists in the cloud.
              </EmptyState>
            </div>
          )}

          <div className="viewer__titlebar">
            <TitleEditor
              clip={clip}
              onSaved={(c) => {
                setClip(c);
                bumpLibrary();
              }}
            />
            <div className="viewer__actions">
              <IconButton
                icon={Star}
                variant="secondary"
                label={clip.favorite ? 'Remove from favorites' : 'Add to favorites'}
                pressed={clip.favorite}
                className={cx('fav-btn', clip.favorite && 'is-on')}
                onClick={() =>
                  void run(
                    'fav',
                    async () => {
                      setClip(await api.updateClip({ id: clip.id, favorite: !clip.favorite }));
                      bumpLibrary();
                    },
                    'Favorite not saved',
                  )
                }
              />
              <Button
                variant="primary"
                icon={CloudUpload}
                busy={busy === 'upload'}
                disabled={
                  up.type === 'uploaded' ||
                  up.type === 'uploading' ||
                  up.type === 'queued' ||
                  (issue !== null && !issue.canRetry)
                }
                onClick={() =>
                  // SEC-315: an upload of an older build asks which account it goes to first.
                  issue?.kind === 'owner_unknown'
                    ? setAdopting(true)
                    : void run(
                        'upload',
                        async () => {
                          await api.uploadClip(clip.id);
                          pushToast({ level: 'success', title: 'Upload queued', body: clip.title });
                          bumpLibrary();
                        },
                        'Upload unavailable',
                      )
                }
              >
                {UPLOAD_BUTTON_LABEL[up.type]}
              </Button>
              <Button
                variant="secondary"
                icon={FolderSearch}
                busy={busy === 'reveal'}
                onClick={() =>
                  void run('reveal', () => api.revealClip(clip.id), 'Could not show the file')
                }
              >
                Show in Explorer
              </Button>
              <IconButton
                icon={Trash2}
                variant="secondary"
                label="Delete clip"
                className="danger-hover"
                onClick={() => setConfirmDelete(true)}
              />
            </div>
          </div>

          <details className="shortcuts">
            <summary>Keyboard shortcuts</summary>
            <dl className="shortcuts__list">
              {PLAYER_SHORTCUTS.map(([k, v]) => (
                <div key={k}>
                  <dt>
                    <Kbd>{k}</Kbd>
                  </dt>
                  <dd>{v}</dd>
                </div>
              ))}
            </dl>
          </details>

          <Card className="viewer__file">
            <div>
              <p className="eyebrow">Details</p>
              <dl className="details">
                <Detail label="Recorded">{formatDateTime(clip.created_at)}</Detail>
                <Detail label="Length">{formatDuration(clip.duration_ms)}</Detail>
                <Detail label="Video">
                  {clip.video.width}×{clip.video.height} · {Math.round(clip.video.fps)} fps
                </Detail>
                <Detail label="Codec">
                  {clip.video.codec.toUpperCase()} · {(clip.video.bitrate_kbps / 1000).toFixed(0)}{' '}
                  Mbps
                </Detail>
                {clip.video.encoder && <Detail label="Encoder">{clip.video.encoder}</Detail>}
                <Detail label="Size">{formatBytes(clip.size_bytes)}</Detail>
              </dl>
            </div>
            <div>
              <p className="eyebrow">Audio tracks</p>
              {clip.audio_tracks.length > 0 ? (
                <ul className="tracks">
                  {clip.audio_tracks.map((t) => {
                    const note = trackVoiceNote(t);
                    return (
                      <li key={t.index}>
                        <span className="tracks__idx tabular">{t.index + 1}</span>
                        <span className="tracks__role">{ROLE_LABEL[t.role]}</span>
                        <span className="subtle tabular">
                          {t.codec.toUpperCase()} · {t.channels === 1 ? 'Mono' : 'Stereo'} ·{' '}
                          {t.bitrate_kbps} kbps
                        </span>
                        {note && <span className="tracks__note">{note}</span>}
                      </li>
                    );
                  })}
                </ul>
              ) : (
                <p className="side-card__hint">No audio was recorded.</p>
              )}
              {clip.local_path && (
                <>
                  <p className="eyebrow eyebrow--spaced">File</p>
                  <p className="path" title={clip.local_path}>
                    {clip.local_path}
                  </p>
                </>
              )}
            </div>
          </Card>
        </div>

        <aside className="viewer__side" aria-label="Clip details">
          <Card className="side-card">
            {manual ? (
              <div className="hl-head">
                <span className="hl-head__manual" aria-hidden>
                  <Hand size={20} />
                </span>
                <div>
                  <p className="eyebrow">Manual clip</p>
                  <p className="hl-head__title">Saved with the hotkey</p>
                </div>
              </div>
            ) : (
              h && (
                <>
                  <div className="hl-head">
                    <ScoreBadge score={h.score} size="lg" />
                    <div>
                      <p className="eyebrow">Highlight score</p>
                      <p className="hl-head__title">{h.title}</p>
                    </div>
                  </div>
                  <KindChips kinds={h.kinds} max={6} />
                  <p className="hl-source">
                    {h.source.type === 'telemetry' && h.source.verified ? (
                      <>
                        <BadgeCheck size={14} aria-hidden /> Verified by tournament server telemetry
                      </>
                    ) : (
                      'Unverified source'
                    )}
                  </p>
                </>
              )
            )}
          </Card>

          {ctx && (
            <Card className="side-card side-card--match">
              <FormatBanner format={ctx.format} region={ctx.region} map={ctx.map} compact />
              <p className="eyebrow">
                <Trophy size={12} aria-hidden /> Match
              </p>
              <p className="side-card__title">{ctx.tournament_name ?? 'CSL match'}</p>
              {ctx.teams.length >= 2 && (
                <p className="versus">
                  <span className="versus__own">{ctx.teams[0]}</span>
                  <span className="versus__vs">vs</span>
                  <span>{ctx.teams[1]}</span>
                </p>
              )}
              <div className="chips-row">
                <span className="livescore__chip">{formatLabel(ctx.format)}</span>
                <span className="livescore__chip">{hubLabel(ctx.region)}</span>
                {ctx.round !== null && <span className="livescore__chip">Round {ctx.round}</span>}
              </div>
            </Card>
          )}

          <Card className="side-card">
            <p className="eyebrow">Tags</p>
            <TagEditor
              clip={clip}
              onSaved={(c) => {
                setClip(c);
                bumpLibrary();
              }}
            />
          </Card>

          <Card className="side-card">
            <div className="side-card__row">
              <p className="eyebrow">Cloud</p>
              <UploadIndicator
                status={
                  live && up.type !== 'failed'
                    ? {
                        type: 'uploading',
                        bytes_sent: live.bytes_sent,
                        bytes_total: live.bytes_total,
                      }
                    : up
                }
                issue={issue}
              />
            </div>
            {(live || up.type === 'uploading') && (
              <ProgressBar
                label="Upload progress"
                value={
                  live
                    ? live.bytes_sent / live.bytes_total
                    : up.type === 'uploading'
                      ? up.bytes_sent / up.bytes_total
                      : 0
                }
              />
            )}
            {issue ? (
              <UploadNote issue={issue} className="side-card__note" />
            ) : (
              up.type === 'failed' && <p className="side-card__error">{up.error}</p>
            )}
            {up.type === 'not_uploaded' && (
              <p className="side-card__hint">
                Only on this PC. Upload to share it with CSL staff and your clan.
              </p>
            )}
            {up.type === 'uploaded' && (
              <p className="side-card__hint">
                {uploadLabel(up)} {formatDateTime(up.uploaded_at)}
              </p>
            )}
          </Card>
        </aside>
      </div>

      {issue?.kind === 'owner_unknown' && (
        <AdoptUploadDialog clip={clip} open={adopting} onClose={() => setAdopting(false)} />
      )}

      <Dialog
        open={confirmDelete}
        tone="danger"
        title="Delete this clip?"
        description={`“${clip.title}” will be removed from your library.`}
        onClose={() => setConfirmDelete(false)}
        footer={
          <>
            <Button variant="ghost" onClick={() => setConfirmDelete(false)}>
              Cancel
            </Button>
            <Button
              variant="danger"
              icon={Trash2}
              busy={busy === 'delete'}
              onClick={() =>
                void run(
                  'delete',
                  async () => {
                    await api.deleteClip(clip.id, deleteFile);
                    forgetThumbnail(clip);
                    setConfirmDelete(false);
                    bumpLibrary();
                    pushToast({ level: 'success', title: 'Clip deleted', body: clip.title });
                    navigate('/clips');
                  },
                  'Clip not deleted',
                )
              }
            >
              Delete
            </Button>
          </>
        }
      >
        <label className="checkline">
          <input
            type="checkbox"
            checked={deleteFile}
            onChange={(e) => setDeleteFile(e.target.checked)}
          />
          Also delete the video file from disk
        </label>
      </Dialog>
    </div>
  );
}
