import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { Link, useNavigate, useParams } from 'react-router-dom';
import {
  ArrowLeft,
  Check,
  Download,
  FolderPlus,
  Info,
  Pencil,
  ShieldAlert,
  UserCheck,
  X,
} from 'lucide-react';
import { useApi } from '../../api/ApiContext';
import type { AdminClipItem, ClipMetadata, ReviewStatus } from '../../api/contracts';
import { decodeDownloadUrl } from '../../api/decoders';
import { QUARANTINED_MESSAGE, describeError, isApiError } from '../../api/errors';
import {
  useAddToCollection,
  useAssign,
  useClip,
  useCollections,
  useCreateCollection,
  useDownloadUrl,
  useReview,
} from '../../api/queries';
import { hasRole, useMe } from '../../auth/AuthProvider';
import { KindChips, clipScore } from '../../components/clipParts';
import { useToast } from '../../components/Toasts';
import {
  Button,
  ErrorState,
  IntegrityBadge,
  LoadingBlock,
  PageHeader,
  ScoreBadge,
  StatusBadge,
  VerifiedBadge,
  VoiceBadge,
  AudioUnderstatedBadge,
} from '../../components/ui';
import { describeSources, mayContainVoice } from '../../lib/audio';
import {
  declaredPrivateAudio,
  NOT_CHECKED_NOTE,
  summariseFileAudioCheck,
} from '../../lib/fileAudio';
import {
  formatBytes,
  formatDuration,
  formatWhenFull,
  hubLabel,
  shortId,
  STATUS_LABEL,
} from '../../lib/format';
import { FormatBanner } from '../../components/brand/FormatBanner';
import { useShortcuts } from '../../lib/shortcuts';
import { useAssigneeNames } from '../useAssigneeNames';

export function ClipDetailPage() {
  const { id = '' } = useParams();
  const q = useClip(id);
  if (q.isPending) return <LoadingBlock label="Loading clip…" />;
  if (q.isError) {
    return (
      <div className="page">
        <BackLink />
        <ErrorState
          error={q.error}
          title="Could not load this clip"
          onRetry={() => {
            void q.refetch();
          }}
        />
      </div>
    );
  }
  return <ClipDetail clip={q.data.clip} item={q.data.item} />;
}

function BackLink() {
  return (
    <Link to="/" className="back-link">
      <ArrowLeft size={14} aria-hidden /> Highlights
    </Link>
  );
}

function ClipDetail({ clip, item }: { clip: ClipMetadata; item: AdminClipItem | null }) {
  const navigate = useNavigate();
  const toast = useToast();
  const api = useApi();
  const review = useReview();
  const [note, setNote] = useState(item?.review_note ?? '');
  const noteRef = useRef<HTMLTextAreaElement>(null);
  const [downloading, setDownloading] = useState(false);

  // Server note changed (after review elsewhere): adopt it unless the user is mid-edit.
  const serverNote = item?.review_note ?? '';
  useEffect(() => {
    if (document.activeElement !== noteRef.current) setNote(serverNote);
  }, [serverNote]);

  const title = clip.highlight?.title || clip.title;
  // T2.9: the file failed the server's SHA-256 check and was deleted; nothing to play or download.
  const quarantined = item?.sha256_verification === 'mismatch' || item?.quarantined_at != null;
  const hashVerified = item?.sha256_verification === 'verified';

  const doReview = useCallback(
    (status: ReviewStatus) => {
      if (quarantined) {
        toast.push('error', QUARANTINED_MESSAGE);
        return;
      }
      review.mutate(
        { id: clip.id, status, note: note.trim() || null },
        {
          onSuccess: () => {
            toast.push('success', `Marked ${STATUS_LABEL[status].toLowerCase()}`);
          },
          onError: (e) => {
            toast.push('error', describeError(e));
          },
        },
      );
    },
    [review, clip.id, note, toast, quarantined],
  );

  const download = useCallback(async () => {
    if (quarantined) {
      toast.push('error', QUARANTINED_MESSAGE);
      return;
    }
    setDownloading(true);
    try {
      // Always request a fresh URL so an expired presign never reaches the user.
      const d = await api.get(`/v1/admin/clips/${clip.id}/download`, decodeDownloadUrl);
      const a = document.createElement('a');
      a.href = d.url;
      a.download = `${title.replace(/[^\w.-]+/g, '_')}.mp4`;
      a.rel = 'noopener noreferrer';
      document.body.appendChild(a);
      a.click();
      a.remove();
    } catch (e) {
      toast.push('error', describeError(e));
    } finally {
      setDownloading(false);
    }
  }, [api, clip.id, title, toast, quarantined]);

  useShortcuts('detail', (a) => {
    if (a.type === 'review') doReview(a.status);
    else if (a.type === 'download') void download();
    else if (a.type === 'back') void navigate(-1);
  });

  const hl = clip.highlight;
  const mc = clip.match_context;
  const uploaded = clip.upload.type === 'uploaded' ? clip.upload.uploaded_at : null;

  return (
    <div className="page">
      <BackLink />
      {mc ? <FormatBanner format={mc.format} region={mc.region} /> : null}
      <PageHeader
        title={title}
        subtitle={
          <span className="inline-meta">
            <ScoreBadge score={clipScore(clip)} />
            <StatusBadge status={item?.review_status} />
            {item ? <VerifiedBadge verified={item.verified} /> : null}
            {item ? <IntegrityBadge state={item.sha256_verification} /> : null}
            {item?.contains_private_audio ? <VoiceBadge /> : null}
            {hl ? <KindChips kinds={hl.kinds} max={6} /> : null}
          </span>
        }
        actions={
          <Button
            variant="primary"
            icon={<Download size={14} aria-hidden />}
            kbd="d"
            loading={downloading}
            disabled={quarantined}
            title={quarantined ? QUARANTINED_MESSAGE : undefined}
            onClick={() => {
              void download();
            }}
          >
            Download original
          </Button>
        }
      />
      {!item ? (
        <p className="notice" role="note">
          <Info size={14} aria-hidden /> Review status, owner and assignee are not available: this
          backend predates <code>GET /v1/admin/clips/{'{id}'}</code>. Open the clip from the queue
          to see them, or update the CSL Capture API.
        </p>
      ) : null}
      {quarantined ? (
        <p className="notice notice-danger" role="note">
          <ShieldAlert size={14} aria-hidden />
          <span>
            <strong>Quarantined</strong>
            {item.quarantined_at != null ? ` on ${formatWhenFull(item.quarantined_at)}` : ''}: the
            uploaded file didn&apos;t match the SHA-256 fingerprint the player&apos;s app declared,
            so CSL Capture cloud deleted it. It cannot be played, downloaded, reviewed or added to
            collections, and the player&apos;s app was told it will not be retried.
          </span>
        </p>
      ) : null}
      <div className="detail-grid">
        <div className="detail-main">
          {quarantined ? (
            <div className="player player-state">
              <div className="state-block">
                <span className="state-icon state-icon-danger">
                  <ShieldAlert size={26} aria-hidden />
                </span>
                <h3>File removed</h3>
                <p>There is no video to show: the quarantined upload was deleted.</p>
              </div>
            </div>
          ) : (
            <VideoPlayer clipId={clip.id} poster={item?.thumbnail_url ?? undefined} />
          )}
          <section className="panel" aria-labelledby="review-h">
            <h2 id="review-h">Review</h2>
            {quarantined ? (
              <p className="muted">
                Review, assignment and collections are closed for a quarantined clip: its file was
                deleted. The player can delete it in the app and record or upload again.
              </p>
            ) : (
              <>
                <label htmlFor="review-note" className="label">
                  Note for the uploader / editors
                </label>
                <textarea
                  id="review-note"
                  ref={noteRef}
                  rows={3}
                  maxLength={2000}
                  value={note}
                  placeholder="e.g. trim the first 2 seconds, great clutch"
                  onChange={(e) => {
                    setNote(e.target.value);
                  }}
                />
                <div className="btn-row">
                  <Button
                    variant="success"
                    kbd="a"
                    icon={<Check size={14} aria-hidden />}
                    loading={review.isPending && review.variables.status === 'approved'}
                    disabled={review.isPending}
                    onClick={() => {
                      doReview('approved');
                    }}
                  >
                    Approve
                  </Button>
                  <Button
                    variant="warn"
                    kbd="e"
                    icon={<Pencil size={14} aria-hidden />}
                    loading={review.isPending && review.variables.status === 'needs_edit'}
                    disabled={review.isPending}
                    onClick={() => {
                      doReview('needs_edit');
                    }}
                  >
                    Needs edit
                  </Button>
                  <Button
                    variant="danger"
                    kbd="r"
                    icon={<X size={14} aria-hidden />}
                    loading={review.isPending && review.variables.status === 'rejected'}
                    disabled={review.isPending}
                    onClick={() => {
                      doReview('rejected');
                    }}
                  >
                    Reject
                  </Button>
                </div>
                {review.isError ? (
                  <p className="field-error" role="alert">
                    {describeError(review.error)}
                  </p>
                ) : null}
              </>
            )}
          </section>
        </div>

        <aside className="detail-side">
          {quarantined ? null : (
            <>
              <AssignPanel clipId={clip.id} item={item} />
              <CollectionPanel clipId={clip.id} />
            </>
          )}
          <section className="panel" aria-labelledby="ctx-h">
            <h2 id="ctx-h">Match context</h2>
            {mc ? (
              <dl className="kv">
                <Row k="Tournament">{mc.tournament_name ?? '—'}</Row>
                <Row k="Clans">{mc.teams.join(' vs ') || '—'}</Row>
                <Row k="Format">{`${mc.format} · ${hubLabel(mc.region)}`}</Row>
                <Row k="Round">{mc.round ?? hl?.round ?? '—'}</Row>
                <Row k="Match">
                  <Link to={`/?match=${mc.match_id}`}>{shortId(mc.match_id)}… clips</Link>
                </Row>
              </dl>
            ) : (
              <p className="muted">No match context (manual clip).</p>
            )}
          </section>
          <section className="panel" aria-labelledby="hl-h">
            <h2 id="hl-h">Highlight</h2>
            {hl ? (
              <dl className="kv">
                <Row k="Player">
                  {item?.owner_display_name ?? '—'}
                  <span className="steamid"> {hl.player}</span>
                </Row>
                <Row k="Score">{hl.score.toFixed(1)} / 100</Row>
                <Row k="Source">
                  {hl.source.type === 'telemetry'
                    ? hl.source.verified
                      ? 'Server telemetry (verified)'
                      : 'Server telemetry (unverified)'
                    : 'Manual hotkey'}
                </Row>
                <Row k="Peak at">{formatWhenFull(hl.peak_ms)}</Row>
                <Row k="Window">{formatDuration(hl.window.end_ms - hl.window.start_ms)}</Row>
                <Row k="Events">{hl.event_ids.length}</Row>
              </dl>
            ) : (
              <p className="muted">No highlight data.</p>
            )}
          </section>
          <section className="panel" aria-labelledby="media-h">
            <h2 id="media-h">Media</h2>
            <dl className="kv">
              <Row k="Video">
                {`${clip.video.codec.toUpperCase()} ${clip.video.width}×${clip.video.height} @ ${clip.video.fps}fps`}
              </Row>
              <Row k="Bitrate">{`${(clip.video.bitrate_kbps / 1000).toFixed(1)} Mbps`}</Row>
              {clip.video.encoder ? <Row k="Encoder">{clip.video.encoder}</Row> : null}
              <Row k="Duration">{formatDuration(clip.duration_ms)}</Row>
              <Row k="Size">{formatBytes(clip.size_bytes)}</Row>
              <Row k="Recorded">{formatWhenFull(clip.created_at)}</Row>
              {uploaded ? <Row k="Uploaded">{formatWhenFull(uploaded)}</Row> : null}
              {item ? (
                <Row k="Integrity">
                  <IntegrityBadge state={item.sha256_verification} />
                </Row>
              ) : null}
              {clip.sha256 ? (
                <Row k={hashVerified ? 'SHA-256' : 'SHA-256 (declared)'}>
                  <code className="hash" title={clip.sha256}>
                    {clip.sha256.slice(0, 16)}…
                  </code>
                </Row>
              ) : null}
            </dl>
            {item ? <AudioCheckSection item={item} /> : null}
            <h3 className="subhead">Audio tracks</h3>
            {clip.audio_tracks.length === 0 ? (
              <p className="muted">No audio tracks.</p>
            ) : (
              <table className="mini-table">
                <thead>
                  <tr>
                    <th scope="col">#</th>
                    <th scope="col">Role</th>
                    <th scope="col">Codec</th>
                    <th scope="col">Format</th>
                    <th scope="col">Sources</th>
                  </tr>
                </thead>
                <tbody>
                  {clip.audio_tracks.map((t) => (
                    <tr key={t.index}>
                      <td>{t.index}</td>
                      <td>{t.role}</td>
                      <td>{t.codec.toUpperCase()}</td>
                      <td>
                        {t.sample_rate / 1000} kHz · {t.channels === 1 ? 'mono' : 'stereo'} ·{' '}
                        {t.bitrate_kbps} kbps
                      </td>
                      <td>
                        <span className="track-sources">
                          {describeSources(t) ?? <span className="muted">not recorded</span>}
                        </span>
                        {mayContainVoice(t) ? <VoiceBadge /> : null}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </section>
        </aside>
      </div>
    </div>
  );
}

function Row({ k, children }: { k: string; children: ReactNode }) {
  return (
    <div>
      <dt>{k}</dt>
      <dd>{children}</dd>
    </div>
  );
}

function VideoPlayer({ clipId, poster }: { clipId: string; poster?: string }) {
  const dl = useDownloadUrl(clipId);
  const ref = useRef<HTMLVideoElement>(null);
  const [src, setSrc] = useState<string | null>(null);
  const resume = useRef<number | null>(null);
  const { refetch } = dl;
  const url = dl.data?.url ?? null;
  const expiresAt = dl.data?.expires_at ?? null;

  // Adopt a refreshed URL right away unless the viewer is mid-playback (then wait for an error).
  useEffect(() => {
    if (!url) return;
    const v = ref.current;
    if (src === null || !v || v.paused || v.ended) setSrc(url);
  }, [url, src]);

  // Refresh shortly before the presigned URL expires.
  useEffect(() => {
    if (!expiresAt) return;
    const t = setTimeout(
      () => {
        void refetch();
      },
      Math.max(5_000, expiresAt - Date.now() - 45_000),
    );
    return () => {
      clearTimeout(t);
    };
  }, [expiresAt, refetch]);

  if (dl.isPending) {
    return (
      <div className="player player-state">
        <LoadingBlock label="Requesting secure video link…" />
      </div>
    );
  }
  if (dl.isError && !src) {
    return (
      <div className="player player-state">
        <ErrorState
          error={dl.error}
          title="Video unavailable"
          onRetry={() => {
            void refetch();
          }}
        />
      </div>
    );
  }
  return (
    <div className="player">
      {/* Captions are not applicable to raw gameplay footage. */}
      {/* eslint-disable-next-line jsx-a11y/media-has-caption */}
      <video
        ref={ref}
        src={src ?? undefined}
        poster={poster}
        controls
        preload="metadata"
        playsInline
        aria-label="Clip preview"
        onError={() => {
          // Presigned URL most likely expired: fetch a new one and resume where we were.
          resume.current = ref.current?.currentTime ?? null;
          void refetch().then((r) => {
            if (r.data) setSrc(r.data.url);
          });
        }}
        onLoadedMetadata={() => {
          if (resume.current !== null && ref.current) {
            ref.current.currentTime = resume.current;
            resume.current = null;
          }
        }}
      />
    </div>
  );
}

function AssignPanel({ clipId, item }: { clipId: string; item: AdminClipItem | null }) {
  const me = useMe();
  const toast = useToast();
  const names = useAssigneeNames();
  const assign = useAssign();
  const [choice, setChoice] = useState('');
  if (!hasRole(me, 'admin')) {
    return (
      <section className="panel" aria-labelledby="as-h">
        <h2 id="as-h">Assignment</h2>
        <p>
          {item?.assigned_editor ? (
            (names.nameOf(item.assigned_editor, item.assigned_editor_name) ?? 'Assigned')
          ) : (
            <span className="muted">Unassigned</span>
          )}
        </p>
      </section>
    );
  }
  const current = item?.assigned_editor ?? '';
  return (
    <section className="panel" aria-labelledby="as-h">
      <h2 id="as-h">Assignment</h2>
      <p className="muted small">
        Currently:{' '}
        {current
          ? (names.nameOf(current, item?.assigned_editor_name) ?? shortId(current))
          : 'unassigned'}
      </p>
      <div className="inline-form">
        <label htmlFor="assign-sel" className="sr-only">
          Assign to editor
        </label>
        <select
          id="assign-sel"
          value={choice || current}
          onChange={(e) => {
            setChoice(e.target.value);
          }}
        >
          <option value="" disabled>
            Choose an editor…
          </option>
          {names.editors.map((u) => (
            <option key={u.user_id} value={u.user_id}>
              {u.display_name}
            </option>
          ))}
        </select>
        <Button
          icon={<UserCheck size={14} aria-hidden />}
          disabled={!choice || choice === current}
          loading={assign.isPending}
          onClick={() => {
            assign.mutate(
              { id: clipId, editorUserId: choice },
              {
                onSuccess: () => {
                  toast.push('success', 'Editor assigned');
                  setChoice('');
                },
                onError: (e) => {
                  toast.push('error', describeError(e));
                },
              },
            );
          }}
        >
          Assign
        </Button>
      </div>
    </section>
  );
}

function CollectionPanel({ clipId }: { clipId: string }) {
  const toast = useToast();
  const cols = useCollections();
  const add = useAddToCollection();
  const create = useCreateCollection();
  const [choice, setChoice] = useState('');
  const [newName, setNewName] = useState('');

  const addTo = (collectionId: string) => {
    add.mutate(
      { collectionId, clipId },
      {
        onSuccess: (c) => {
          toast.push('success', `Added to “${c.name}”`);
        },
        onError: (e) => {
          toast.push(
            'error',
            isApiError(e) && e.status === 409 ? 'Already in that collection' : describeError(e),
          );
        },
      },
    );
  };

  return (
    <section className="panel" aria-labelledby="col-h">
      <h2 id="col-h">Add to collection</h2>
      {cols.isError ? (
        <p className="field-error" role="alert">
          {describeError(cols.error)}
        </p>
      ) : null}
      <div className="inline-form">
        <label htmlFor="col-sel" className="sr-only">
          Collection
        </label>
        <select
          id="col-sel"
          value={choice}
          disabled={cols.isPending}
          onChange={(e) => {
            setChoice(e.target.value);
          }}
        >
          <option value="">{cols.isPending ? 'Loading…' : 'Choose a collection…'}</option>
          {(cols.data?.items ?? []).map((c) => (
            <option key={c.id} value={c.id}>
              {c.name} ({c.item_count})
            </option>
          ))}
        </select>
        <Button
          icon={<FolderPlus size={14} aria-hidden />}
          disabled={!choice}
          loading={add.isPending}
          onClick={() => {
            addTo(choice);
          }}
        >
          Add
        </Button>
      </div>
      <form
        className="inline-form"
        onSubmit={(e) => {
          e.preventDefault();
          const name = newName.trim();
          if (!name) return;
          create.mutate(
            { name },
            {
              onSuccess: (c) => {
                setNewName('');
                addTo(c.id);
              },
              onError: (err) => {
                toast.push('error', describeError(err));
              },
            },
          );
        }}
      >
        <label htmlFor="col-new" className="sr-only">
          New collection name
        </label>
        <input
          id="col-new"
          value={newName}
          maxLength={120}
          placeholder="…or create a new collection"
          onChange={(e) => {
            setNewName(e.target.value);
          }}
        />
        <Button type="submit" loading={create.isPending} disabled={!newName.trim()}>
          Create &amp; add
        </Button>
      </form>
    </section>
  );
}

/** SEC-305: what the app declared against what the server found in the uploaded file. */
function AudioCheckSection({ item }: { item: AdminClipItem }) {
  const check = item.file_audio_check;
  const declared = declaredPrivateAudio(item) ? 'may contain voice' : 'game only';
  const summary = check ? summariseFileAudioCheck(check) : null;
  return (
    <section aria-labelledby="audio-check-h" className="audio-check">
      <h3 className="subhead" id="audio-check-h">
        Track labels in file
      </h3>
      <p className="muted">
        These are the labels stored in the file. They help spot mistakes, but a modified file can
        carry wrong labels.
      </p>
      <dl className="kv">
        <Row k="Declared">{declared}</Row>
        <Row k="Labels in file">
          {summary
            ? summary.reason
              ? `${summary.found} (${summary.reason})`
              : summary.found
            : 'Not checked'}
        </Row>
      </dl>
      <p className="muted">{summary ? summary.detail : NOT_CHECKED_NOTE}</p>
      {check?.declared_understates ? (
        <p>
          <AudioUnderstatedBadge />
        </p>
      ) : null}
    </section>
  );
}
