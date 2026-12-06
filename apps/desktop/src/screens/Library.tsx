import {
  CloudUpload,
  Keyboard,
  Radar,
  Search,
  SearchX,
  Star,
  Trash2,
  Trophy,
  Video,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { ClipCard } from '../components/ClipCard';
import { Dialog } from '../components/Dialog';
import { VirtualGrid } from '../components/VirtualGrid';
import { Button, EmptyState, Kbd, Select, Spinner, cx } from '../components/ui';
import { api } from '../lib/api';
import type { ClipMetadata, ClipQuery, ClipSort } from '../lib/contracts';
import { formatBytes } from '../lib/format';
import { forgetThumbnail } from '../lib/thumbnails';
import { bumpLibrary, pushToast, settingsStore } from '../state/app';
import { useStore } from '../state/store';
import { useClipQuery } from '../state/useClips';

export const PAGE_SIZE = 60;

const SORTS: { value: ClipSort; label: string }[] = [
  { value: 'newest', label: 'Newest first' },
  { value: 'oldest', label: 'Oldest first' },
  { value: 'score', label: 'Highest score' },
  { value: 'size', label: 'Largest files' },
];

const SCORES: { value: string; label: string }[] = [
  { value: '', label: 'Any score' },
  { value: '25', label: 'Score 25+' },
  { value: '50', label: 'Score 50+' },
  { value: '75', label: 'Score 75+' },
  { value: '90', label: 'Score 90+' },
];

function useDebounced<T>(value: T, ms: number): T {
  const [v, setV] = useState(value);
  useEffect(() => {
    const t = setTimeout(() => setV(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return v;
}

function FilterToggle({
  active,
  onClick,
  icon: Icon,
  children,
}: {
  active: boolean;
  onClick: () => void;
  icon: typeof Star;
  children: string;
}) {
  return (
    <button
      type="button"
      className={cx('filter-chip', active && 'is-active')}
      aria-pressed={active}
      onClick={onClick}
    >
      <Icon size={14} aria-hidden fill={active && Icon === Star ? 'currentColor' : 'none'} />
      {children}
    </button>
  );
}

export function HowClipsAreMade({ hotkey }: { hotkey: string }) {
  return (
    <ol className="howto" aria-label="How clips are created">
      <li>
        <span className="howto__icon" aria-hidden>
          <Video size={18} />
        </span>
        <span className="howto__title">Buffer runs in the background</span>
        <span className="howto__body">
          The replay buffer keeps your last minutes of Rust in memory — nothing touches the game.
        </span>
      </li>
      <li>
        <span className="howto__icon" aria-hidden>
          <Radar size={18} />
        </span>
        <span className="howto__title">CSL detects the highlight</span>
        <span className="howto__body">
          The tournament server reports multi-kills, clutches and team wipes with a score.
        </span>
      </li>
      <li>
        <span className="howto__icon" aria-hidden>
          <Keyboard size={18} />
        </span>
        <span className="howto__title">Or clip it yourself</span>
        <span className="howto__body">
          Press <Kbd>{hotkey}</Kbd> to save what just happened.
        </span>
      </li>
    </ol>
  );
}

export function Library() {
  const settings = useStore(settingsStore);
  const [search, setSearch] = useState('');
  const [favorites, setFavorites] = useState(false);
  const [matchOnly, setMatchOnly] = useState(false);
  const [minScore, setMinScore] = useState('');
  const [sort, setSort] = useState<ClipSort>('newest');
  // Paging resets whenever the filter changes: pages are remembered per filter key.
  const [paging, setPaging] = useState({ filter: '', pages: 1 });
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleteFiles, setDeleteFiles] = useState(true);
  const [working, setWorking] = useState(false);
  const lastToggled = useRef<string | null>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const debouncedSearch = useDebounced(search, 180);

  const filterKey = JSON.stringify([debouncedSearch, favorites, matchOnly, minScore, sort]);
  const pages = paging.filter === filterKey ? paging.pages : 1;
  const query: ClipQuery = useMemo(
    () => ({
      search: debouncedSearch.trim() || null,
      favorites_only: favorites,
      match_only: matchOnly,
      min_score: minScore === '' ? null : Number(minScore),
      sort,
      limit: PAGE_SIZE * pages,
      offset: 0,
    }),
    [debouncedSearch, favorites, matchOnly, minScore, sort, pages],
  );
  const { data, loading, error, fetchedAt: now } = useClipQuery(query);
  const items = useMemo(() => data?.items ?? [], [data]);
  const total = data?.total ?? 0;
  const filtered = Boolean(query.search) || favorites || matchOnly || minScore !== '';

  // Ctrl+F focuses search; Escape clears the selection.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        searchRef.current?.focus();
      } else if (e.key === 'Escape' && selected.size > 0 && !confirmDelete) {
        setSelected(new Set());
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [selected.size, confirmDelete]);

  const toggleSelect = useCallback(
    (id: string, range: boolean) => {
      setSelected((prev) => {
        const next = new Set(prev);
        const anchor = lastToggled.current;
        if (range && anchor) {
          const a = items.findIndex((c) => c.id === anchor);
          const b = items.findIndex((c) => c.id === id);
          if (a !== -1 && b !== -1) {
            const [lo, hi] = a < b ? [a, b] : [b, a];
            for (const c of items.slice(lo, hi + 1)) next.add(c.id);
            return next;
          }
        }
        if (next.has(id)) next.delete(id);
        else next.add(id);
        return next;
      });
      lastToggled.current = id;
    },
    [items],
  );

  const selectedClips = items.filter((c) => selected.has(c.id));
  const totalBytes = useMemo(() => items.reduce((sum, c) => sum + c.size_bytes, 0), [items]);

  const onEndReached = useCallback(() => {
    if (!loading && items.length < total) setPaging({ filter: filterKey, pages: pages + 1 });
  }, [loading, items.length, total, filterKey, pages]);

  const uploadSelected = async () => {
    setWorking(true);
    const results = await Promise.allSettled(selectedClips.map((c) => api.uploadClip(c.id)));
    setWorking(false);
    const failed = results.filter((r): r is PromiseRejectedResult => r.status === 'rejected');
    if (failed.length > 0) {
      const reason: unknown = failed[0]?.reason;
      pushToast({
        level: 'warning',
        title:
          failed.length === results.length
            ? 'Upload unavailable'
            : `${failed.length} uploads not started`,
        body: reason instanceof Error ? reason.message : String(reason),
      });
    } else {
      pushToast({
        level: 'success',
        title: 'Added to upload queue',
        body: `${results.length} clips queued.`,
      });
      setSelected(new Set());
    }
    bumpLibrary();
  };

  const deleteSelected = async () => {
    setWorking(true);
    const targets = selectedClips;
    const results = await Promise.allSettled(targets.map((c) => api.deleteClip(c.id, deleteFiles)));
    setWorking(false);
    setConfirmDelete(false);
    targets.forEach((c, i) => {
      if (results[i]?.status === 'fulfilled') forgetThumbnail(c);
    });
    const failed = results.filter((r) => r.status === 'rejected').length;
    pushToast(
      failed > 0
        ? {
            level: 'error',
            title: 'Some clips were not deleted',
            body: `${failed} of ${results.length} failed.`,
          }
        : {
            level: 'success',
            title: `Deleted ${results.length} clip${results.length === 1 ? '' : 's'}`,
            body: deleteFiles ? 'Files removed from disk.' : 'Files kept on disk.',
          },
    );
    setSelected(new Set());
    bumpLibrary();
  };

  const clearFilters = () => {
    setSearch('');
    setFavorites(false);
    setMatchOnly(false);
    setMinScore('');
  };

  const renderItem = (clip: ClipMetadata) => (
    <ClipCard
      clip={clip}
      selected={selected.has(clip.id)}
      selectionMode={selected.size > 0}
      onToggleSelect={toggleSelect}
      now={now}
    />
  );

  return (
    <div className="page page--library">
      <div className="page__head">
        <div>
          <h1 className="page__title display">Clips</h1>
          <p className="page__sub" aria-live="polite">
            {data ? (
              <>
                <span className="tabular">{total}</span> {filtered ? 'matching' : ''} clip
                {total === 1 ? '' : 's'}
                {!filtered && total > 0 && (
                  <>
                    {' · '}
                    <span className="tabular">{formatBytes(totalBytes)}</span>
                  </>
                )}
              </>
            ) : (
              'Loading library…'
            )}
          </p>
        </div>
      </div>

      <div className="toolbar" role="toolbar" aria-label="Filter clips">
        <div className="search">
          <Search size={16} aria-hidden className="search__icon" />
          <input
            ref={searchRef}
            className="search__input"
            type="search"
            placeholder="Search titles, clans, tournaments, tags"
            aria-label="Search clips"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
          {search && (
            <button
              type="button"
              className="search__clear"
              aria-label="Clear search"
              onClick={() => setSearch('')}
            >
              <X size={14} aria-hidden />
            </button>
          )}
          <Kbd>Ctrl+F</Kbd>
        </div>
        <FilterToggle active={favorites} onClick={() => setFavorites((v) => !v)} icon={Star}>
          Favorites
        </FilterToggle>
        <FilterToggle active={matchOnly} onClick={() => setMatchOnly((v) => !v)} icon={Trophy}>
          Match clips
        </FilterToggle>
        <Select
          aria-label="Minimum score"
          value={minScore}
          onChange={(e) => setMinScore(e.target.value)}
          className="select--compact"
        >
          {SCORES.map((s) => (
            <option key={s.value} value={s.value}>
              {s.label}
            </option>
          ))}
        </Select>
        <span className="toolbar__spacer" />
        <Select
          aria-label="Sort clips"
          value={sort}
          onChange={(e) => setSort(e.target.value as ClipSort)}
          className="select--compact"
        >
          {SORTS.map((s) => (
            <option key={s.value} value={s.value}>
              {s.label}
            </option>
          ))}
        </Select>
      </div>

      {selected.size > 0 && (
        <div className="selection-bar" role="region" aria-label="Selection">
          <span className="selection-bar__count">
            <span className="tabular">{selected.size}</span> selected
          </span>
          <Button
            size="sm"
            variant="ghost"
            onClick={() => setSelected(new Set(items.map((c) => c.id)))}
          >
            Select all {items.length}
          </Button>
          <span className="toolbar__spacer" />
          <Button
            size="sm"
            variant="secondary"
            icon={CloudUpload}
            busy={working && !confirmDelete}
            onClick={uploadSelected}
          >
            Upload
          </Button>
          <Button size="sm" variant="danger" icon={Trash2} onClick={() => setConfirmDelete(true)}>
            Delete
          </Button>
          <Button size="sm" variant="ghost" icon={X} onClick={() => setSelected(new Set())}>
            Clear
          </Button>
        </div>
      )}

      <div className="library-body">
        {error && !data ? (
          <EmptyState icon={SearchX} title="Couldn't load your clips">
            {error.message}
          </EmptyState>
        ) : !data ? (
          <div className="center-fill">
            <Spinner label="Loading clips" />
          </div>
        ) : items.length === 0 && filtered ? (
          <EmptyState
            icon={SearchX}
            title="No clips match these filters"
            actions={
              <Button variant="secondary" onClick={clearFilters}>
                Clear filters
              </Button>
            }
          >
            Try a lower minimum score or a different search.
          </EmptyState>
        ) : items.length === 0 ? (
          <EmptyState icon={Video} title="Your highlights will live here" art="operator">
            <p>
              Clips are created automatically during CSL scrims and matches, or whenever you save
              one yourself.
            </p>
            <HowClipsAreMade hotkey={settings?.hotkeys.save_clip ?? 'Alt+F10'} />
          </EmptyState>
        ) : (
          <VirtualGrid
            items={items}
            getKey={(c) => c.id}
            renderItem={renderItem}
            minColumnWidth={260}
            bodyHeight={104}
            gap={20}
            onEndReached={onEndReached}
            label="Clips"
          />
        )}
      </div>

      <Dialog
        open={confirmDelete}
        tone="danger"
        title={`Delete ${selected.size} clip${selected.size === 1 ? '' : 's'}?`}
        description="Deleted clips are removed from your library. Uploaded copies in the cloud are not affected."
        onClose={() => setConfirmDelete(false)}
        footer={
          <>
            <Button variant="ghost" onClick={() => setConfirmDelete(false)}>
              Cancel
            </Button>
            <Button variant="danger" icon={Trash2} busy={working} onClick={deleteSelected}>
              Delete
            </Button>
          </>
        }
      >
        <label className="checkline">
          <input
            type="checkbox"
            checked={deleteFiles}
            onChange={(e) => setDeleteFiles(e.target.checked)}
          />
          Also delete the video files from disk
        </label>
      </Dialog>
    </div>
  );
}
