import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Link, useNavigate, useSearchParams } from 'react-router-dom';
import { Check, Keyboard, Pencil, ShieldCheck, X } from 'lucide-react';
import type { AdminClipItem, ReviewStatus } from '../../api/contracts';
import { describeError } from '../../api/errors';
import { useQueue, useReview } from '../../api/queries';
import {
  clipScore,
  ClipThumb,
  HoverPreview,
  KindChips,
  clipTitle,
  isTopClip,
  matchLabel,
} from '../../components/clipParts';
import { TopClipMark } from '../../components/brand/Crown';
import { FormatBanner, commonFormat } from '../../components/brand/FormatBanner';
import { Modal } from '../../components/Modal';
import { useToast } from '../../components/Toasts';
import {
  Button,
  EmptyState,
  ErrorState,
  PageHeader,
  ScoreBadge,
  SkeletonRows,
  IntegrityBadge,
  StatusBadge,
  VerifiedBadge,
  VoiceBadge,
  AudioUnderstatedBadge,
  LabelsUnreadableBadge,
} from '../../components/ui';
import { formatWhen, formatWhenFull, STATUS_LABEL } from '../../lib/format';
import { labelsUnreadable } from '../../lib/fileAudio';
import { useShortcuts, type ShortcutAction } from '../../lib/shortcuts';
import { useAssigneeNames } from '../useAssigneeNames';
import { FilterBar } from './FilterBar';
import {
  DEFAULT_FILTERS,
  activeFilterCount,
  parseFilters,
  serializeFilters,
  toApiQuery,
  type QueueFilters,
} from './filters';

export function QueuePage() {
  const [params, setParams] = useSearchParams();
  const navigate = useNavigate();
  const toast = useToast();
  const filters = useMemo(() => parseFilters(params), [params]);
  const apiQuery = useMemo(() => toApiQuery(filters), [filters]);
  const q = useQueue(apiQuery);
  const review = useReview();
  const names = useAssigneeNames();
  const [active, setActive] = useState(0);
  const [helpOpen, setHelpOpen] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  const sentinelRef = useRef<HTMLDivElement>(null);

  const items = useMemo(() => q.data?.pages.flatMap((p) => p.items) ?? [], [q.data]);

  const setFilters = useCallback(
    (patch: Partial<QueueFilters>) => {
      setParams(serializeFilters({ ...filters, ...patch }), { replace: true });
      setActive(0);
    },
    [filters, setParams],
  );

  // Infinite scroll
  const { hasNextPage, isFetchingNextPage, fetchNextPage } = q;
  useEffect(() => {
    const el = sentinelRef.current;
    if (!el || !hasNextPage || typeof IntersectionObserver === 'undefined') return;
    const io = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting) && !isFetchingNextPage) void fetchNextPage();
      },
      { rootMargin: '400px' },
    );
    io.observe(el);
    return () => {
      io.disconnect();
    };
  }, [hasNextPage, isFetchingNextPage, fetchNextPage, items.length]);

  const clampedActive = Math.min(active, Math.max(0, items.length - 1));
  const activeItem: AdminClipItem | undefined = items[clampedActive];

  const doReview = useCallback(
    (item: AdminClipItem, status: ReviewStatus) => {
      review.mutate(
        { id: item.clip.id, status },
        {
          onSuccess: () => {
            toast.push('success', `${STATUS_LABEL[status]}: ${clipTitle(item)}`);
          },
          onError: (e) => {
            toast.push('error', describeError(e));
          },
        },
      );
    },
    [review, toast],
  );

  useShortcuts('queue', (a: ShortcutAction) => {
    switch (a.type) {
      case 'next':
        setActive((i) => Math.min(items.length - 1, i + 1));
        break;
      case 'prev':
        setActive((i) => Math.max(0, i - 1));
        break;
      case 'open':
        if (activeItem) void navigate(`/clips/${activeItem.clip.id}`);
        break;
      case 'review':
        if (activeItem) doReview(activeItem, a.status);
        break;
      case 'help':
        setHelpOpen(true);
        break;
      case 'focus_search':
        searchRef.current?.focus();
        break;
      default:
        break;
    }
  });

  // Keep the active row in view.
  useEffect(() => {
    document
      .querySelector<HTMLElement>(`[data-row-index="${clampedActive}"]`)
      ?.scrollIntoView({ block: 'nearest' });
  }, [clampedActive]);

  const filtered = activeFilterCount(filters) > 0;
  // A queue filtered to one match is scoped to that match's format: show its banner. The format
  // comes from the clips' own match context (never guessed); mixed/unknown -> no banner.
  const scopedFormat = filters.match
    ? commonFormat(items.map((i) => i.clip.match_context?.format))
    : null;
  const scopedRegion = scopedFormat ? items[0]?.clip.match_context?.region : undefined;

  return (
    <div className="page">
      {scopedFormat ? <FormatBanner format={scopedFormat} region={scopedRegion} /> : null}
      <PageHeader
        title="Highlights"
        subtitle="Uploaded clips awaiting editorial review"
        actions={
          <Button
            icon={<Keyboard size={14} aria-hidden />}
            kbd="?"
            onClick={() => {
              setHelpOpen(true);
            }}
          >
            Shortcuts
          </Button>
        }
      />
      <FilterBar
        filters={filters}
        onChange={setFilters}
        onClear={() => {
          setParams(
            serializeFilters({ ...DEFAULT_FILTERS, view: filters.view, sort: filters.sort }),
            {
              replace: true,
            },
          );
        }}
        searchRef={searchRef}
      />

      {q.isPending ? (
        <SkeletonRows rows={10} cols={7} />
      ) : q.isError ? (
        <ErrorState
          error={q.error}
          onRetry={() => {
            void q.refetch();
          }}
          title="Could not load the highlight queue"
        />
      ) : items.length === 0 && !hasNextPage ? (
        <EmptyState
          title={filtered ? 'No clips match these filters' : 'Nothing to review. Yet.'}
          hint={
            filtered
              ? 'Try widening the score, date range or status.'
              : 'Clips land here once players upload them from the CSL Capture desktop app.'
          }
          action={
            filtered ? (
              <Button
                onClick={() => {
                  setParams(new URLSearchParams(), { replace: true });
                }}
              >
                Clear filters
              </Button>
            ) : undefined
          }
        />
      ) : (
        <>
          <div className="result-meta" aria-live="polite">
            {items.length} clip{items.length === 1 ? '' : 's'} loaded
            {hasNextPage ? ' · more available' : ''}
          </div>
          {filters.view === 'table' ? (
            <ClipTable
              items={items}
              active={clampedActive}
              onActivate={setActive}
              onReview={doReview}
              nameOf={names.nameOf}
              busy={review.isPending}
            />
          ) : (
            <ClipGrid
              items={items}
              active={clampedActive}
              onActivate={setActive}
              onReview={doReview}
            />
          )}
          <div ref={sentinelRef} className="sentinel">
            {hasNextPage ? (
              <Button
                loading={isFetchingNextPage}
                onClick={() => {
                  void fetchNextPage();
                }}
              >
                Load more
              </Button>
            ) : (
              <span className="muted">End of queue</span>
            )}
          </div>
        </>
      )}
      {helpOpen ? (
        <ShortcutHelp
          onClose={() => {
            setHelpOpen(false);
          }}
        />
      ) : null}
    </div>
  );
}

function RowActions({
  item,
  onReview,
}: {
  item: AdminClipItem;
  onReview: (i: AdminClipItem, s: ReviewStatus) => void;
}) {
  const t = clipTitle(item);
  return (
    <span className="row-actions">
      <button
        className="icon-btn ok"
        aria-label={`Approve ${t}`}
        title="Approve (a)"
        onClick={() => {
          onReview(item, 'approved');
        }}
      >
        <Check size={15} aria-hidden />
      </button>
      <button
        className="icon-btn warn"
        aria-label={`Mark needs edit: ${t}`}
        title="Needs edit (e)"
        onClick={() => {
          onReview(item, 'needs_edit');
        }}
      >
        <Pencil size={14} aria-hidden />
      </button>
      <button
        className="icon-btn bad"
        aria-label={`Reject ${t}`}
        title="Reject (r)"
        onClick={() => {
          onReview(item, 'rejected');
        }}
      >
        <X size={15} aria-hidden />
      </button>
    </span>
  );
}

function ClipTable({
  items,
  active,
  onActivate,
  onReview,
  nameOf,
  busy,
}: {
  items: AdminClipItem[];
  active: number;
  onActivate: (i: number) => void;
  onReview: (i: AdminClipItem, s: ReviewStatus) => void;
  nameOf: (id: string | null | undefined, serverName?: string | null) => string | null;
  busy: boolean;
}) {
  return (
    <div className="table-wrap" aria-busy={busy}>
      <table className="data-table">
        <caption className="sr-only">Highlight review queue</caption>
        <thead>
          <tr>
            <th scope="col" className="col-score">
              Score
            </th>
            <th scope="col">Clip</th>
            <th scope="col">Kinds</th>
            <th scope="col">Match</th>
            <th scope="col">Created (UTC)</th>
            <th scope="col">Status</th>
            <th scope="col">Assignee</th>
            <th scope="col" className="col-actions">
              <span className="sr-only">Quick review</span>
            </th>
          </tr>
        </thead>
        <tbody>
          {items.map((item, i) => {
            const m = matchLabel(item);
            const assignee = nameOf(item.assigned_editor, item.assigned_editor_name);
            return (
              <tr
                key={item.clip.id}
                data-row-index={i}
                className={i === active ? 'active' : undefined}
                aria-current={i === active ? 'true' : undefined}
                onMouseDown={() => {
                  onActivate(i);
                }}
              >
                <td className="col-score">
                  <ScoreBadge score={clipScore(item.clip)} />
                  {isTopClip(item.clip) ? <TopClipMark /> : null}
                </td>
                <td className="col-clip">
                  <Link to={`/clips/${item.clip.id}`} className="clip-link">
                    {clipTitle(item)}
                  </Link>
                  <HoverPreview item={item} />
                  <span className="sub" title={`SteamID64 ${item.owner_steam_id}`}>
                    {item.owner_display_name}
                    {item.verified ? (
                      <ShieldCheck size={12} className="verified-ico" aria-label="Verified" />
                    ) : null}
                  </span>
                </td>
                <td>
                  <KindChips kinds={item.clip.highlight?.kinds ?? []} max={2} />
                </td>
                <td className="col-match">
                  <span className="cell-main">{m.teams}</span>
                  <span className="sub">
                    {item.tournament_name ?? '—'} · {item.clip.match_context?.format ?? '—'}
                    {m.round ? ` · ${m.round}` : ''}
                  </span>
                </td>
                <td title={formatWhenFull(item.clip.created_at)}>
                  {formatWhen(item.clip.created_at)}
                </td>
                <td>
                  <span className="status-stack">
                    <StatusBadge status={item.review_status} />
                    <IntegrityBadge state={item.sha256_verification} compact />
                    {item.contains_private_audio ? <VoiceBadge /> : null}
                    {item.file_audio_check?.declared_understates ? (
                      <AudioUnderstatedBadge compact />
                    ) : null}
                    {labelsUnreadable(item) ? <LabelsUnreadableBadge /> : null}
                  </span>
                </td>
                <td>{assignee ?? <span className="muted">Unassigned</span>}</td>
                <td className="col-actions">
                  <RowActions item={item} onReview={onReview} />
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function ClipGrid({
  items,
  active,
  onActivate,
  onReview,
}: {
  items: AdminClipItem[];
  active: number;
  onActivate: (i: number) => void;
  onReview: (i: AdminClipItem, s: ReviewStatus) => void;
}) {
  return (
    <ul className="grid">
      {items.map((item, i) => {
        const m = matchLabel(item);
        return (
          <li
            key={item.clip.id}
            data-row-index={i}
            className={`card${i === active ? ' active' : ''}`}
            aria-current={i === active ? 'true' : undefined}
          >
            <Link
              to={`/clips/${item.clip.id}`}
              className="card-link"
              tabIndex={-1}
              aria-hidden="true"
            >
              <ClipThumb item={item} />
            </Link>
            <div className="card-body">
              <Link
                to={`/clips/${item.clip.id}`}
                className="clip-link"
                onFocus={() => {
                  onActivate(i);
                }}
              >
                {clipTitle(item)}
              </Link>
              <span className="sub">
                {item.owner_display_name} · {m.teams}
                {m.round ? ` · ${m.round}` : ''}
              </span>
              <KindChips kinds={item.clip.highlight?.kinds ?? []} max={2} />
              <IntegrityBadge state={item.sha256_verification} />
              {item.contains_private_audio ? <VoiceBadge /> : null}
              {item.file_audio_check?.declared_understates ? (
                <AudioUnderstatedBadge compact />
              ) : null}
              {labelsUnreadable(item) ? <LabelsUnreadableBadge /> : null}
              <div className="card-foot">
                <StatusBadge status={item.review_status} />
                <VerifiedBadge verified={item.verified} />
                <RowActions item={item} onReview={onReview} />
              </div>
            </div>
          </li>
        );
      })}
    </ul>
  );
}

export function ShortcutHelp({ onClose }: { onClose: () => void }) {
  const rows: [string, string][] = [
    ['j / ↓', 'Next clip'],
    ['k / ↑', 'Previous clip'],
    ['Enter', 'Open clip'],
    ['a', 'Approve'],
    ['r', 'Reject'],
    ['e', 'Needs edit'],
    ['/', 'Search player'],
    ['?', 'This help'],
  ];
  return (
    <Modal title="Keyboard shortcuts" onClose={onClose}>
      <dl className="kbd-list">
        {rows.map(([k, d]) => (
          <div key={k}>
            <dt>
              <kbd>{k}</kbd>
            </dt>
            <dd>{d}</dd>
          </div>
        ))}
      </dl>
      <p className="muted">In the clip view: a / r / e review, d download, Esc back.</p>
    </Modal>
  );
}
