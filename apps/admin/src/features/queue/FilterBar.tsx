import { useEffect, useId, useRef, useState, type RefObject } from 'react';
import { LayoutGrid, Rows3, Search, X } from 'lucide-react';
import { HIGHLIGHT_FILTER_TAGS, REVIEW_STATUSES, type HighlightKindTag } from '../../api/contracts';
import { useMatches, useTournaments } from '../../api/queries';
import { Button } from '../../components/ui';
import { KIND_TAG_LABEL, STATUS_LABEL } from '../../lib/format';
import { activeFilterCount, type QueueFilters, type SortKey } from './filters';

function DebouncedInput({
  value,
  onCommit,
  label,
  placeholder,
  inputRef,
  type = 'text',
  min,
  max,
  className,
}: {
  value: string;
  onCommit: (v: string) => void;
  label: string;
  placeholder?: string;
  inputRef?: RefObject<HTMLInputElement | null>;
  type?: 'text' | 'number' | 'date';
  min?: number;
  max?: number;
  className?: string;
}) {
  const id = useId();
  const [local, setLocal] = useState(value);
  const [seen, setSeen] = useState(value);
  const commitRef = useRef(onCommit);
  useEffect(() => {
    commitRef.current = onCommit;
  });
  // External change (back/forward, "clear filters") wins over local edits.
  if (seen !== value) {
    setSeen(value);
    setLocal(value);
  }
  useEffect(() => {
    if (local === value) return;
    const t = setTimeout(() => {
      commitRef.current(local);
    }, 350);
    return () => {
      clearTimeout(t);
    };
  }, [local, value]);
  return (
    <div className={`field ${className ?? ''}`}>
      <label htmlFor={id}>{label}</label>
      <input
        id={id}
        ref={inputRef}
        type={type}
        value={local}
        placeholder={placeholder}
        min={min}
        max={max}
        autoComplete="off"
        onChange={(e) => {
          setLocal(e.target.value);
        }}
        onKeyDown={(e) => {
          if (e.key === 'Enter') onCommit(local);
        }}
      />
    </div>
  );
}

function SelectField({
  label,
  value,
  onChange,
  children,
  className,
}: {
  label: string;
  value: string;
  onChange: (v: string) => void;
  children: React.ReactNode;
  className?: string;
}) {
  const id = useId();
  return (
    <div className={`field ${className ?? ''}`}>
      <label htmlFor={id}>{label}</label>
      <select
        id={id}
        value={value}
        onChange={(e) => {
          onChange(e.target.value);
        }}
      >
        {children}
      </select>
    </div>
  );
}

export function FilterBar({
  filters,
  onChange,
  onClear,
  searchRef,
}: {
  filters: QueueFilters;
  onChange: (patch: Partial<QueueFilters>) => void;
  onClear: () => void;
  searchRef: RefObject<HTMLInputElement | null>;
}) {
  const tournaments = useTournaments();
  const matches = useMatches({ tournament: filters.tournament || undefined });
  const count = activeFilterCount(filters);
  const tournamentItems = tournaments.data?.items ?? [];
  const known = tournamentItems.some((t) => t.id === filters.tournament);

  return (
    <section className="filters" aria-label="Filters">
      <div className="filters-top">
        <div className="seg" role="group" aria-label="Review status">
          {(['all', ...REVIEW_STATUSES] as const).map((s) => (
            <button
              key={s}
              type="button"
              className={`seg-btn${filters.status === s ? ' on' : ''}`}
              aria-pressed={filters.status === s}
              onClick={() => {
                onChange({ status: s });
              }}
            >
              {s === 'all' ? 'All' : STATUS_LABEL[s]}
            </button>
          ))}
        </div>
        <div className="filters-right">
          <SelectField
            label="Sort"
            value={filters.sort}
            onChange={(v) => {
              onChange({ sort: v as SortKey });
            }}
          >
            <option value="newest">Newest first</option>
            <option value="oldest">Oldest first</option>
            <option value="score">Highest score</option>
          </SelectField>
          <div className="seg" role="group" aria-label="View">
            <button
              type="button"
              className={`seg-btn icon${filters.view === 'table' ? ' on' : ''}`}
              aria-pressed={filters.view === 'table'}
              aria-label="Table view"
              title="Table view"
              onClick={() => {
                onChange({ view: 'table' });
              }}
            >
              <Rows3 size={15} aria-hidden />
            </button>
            <button
              type="button"
              className={`seg-btn icon${filters.view === 'grid' ? ' on' : ''}`}
              aria-pressed={filters.view === 'grid'}
              aria-label="Grid view"
              title="Grid view"
              onClick={() => {
                onChange({ view: 'grid' });
              }}
            >
              <LayoutGrid size={15} aria-hidden />
            </button>
          </div>
        </div>
      </div>
      <div className="filters-grid">
        <SelectField
          label="Tournament"
          value={filters.tournament}
          onChange={(v) => {
            onChange({ tournament: v, match: '' });
          }}
        >
          <option value="">All tournaments</option>
          {filters.tournament && !known && !tournaments.isPending ? (
            <option value={filters.tournament}>{filters.tournament}</option>
          ) : null}
          {tournamentItems.map((t) => (
            <option key={t.id} value={t.id}>
              {t.name}
            </option>
          ))}
        </SelectField>
        <SelectField
          label="Match"
          value={filters.match}
          onChange={(v) => {
            onChange({ match: v });
          }}
        >
          <option value="">All matches</option>
          {filters.match && !(matches.data?.items ?? []).some((m) => m.id === filters.match) ? (
            <option value={filters.match}>{filters.match.slice(0, 8)}…</option>
          ) : null}
          {(matches.data?.items ?? []).map((m) => (
            <option key={m.id} value={m.id}>
              {m.teams.map((t) => t.name).join(' vs ') || m.id.slice(0, 8)} · {m.format}
            </option>
          ))}
        </SelectField>
        <DebouncedInput
          label="Clan"
          value={filters.team}
          placeholder="Clan name"
          onCommit={(v) => {
            onChange({ team: v.trim() });
          }}
        />
        <div className="field-search">
          <Search size={14} aria-hidden />
          <DebouncedInput
            label="Player"
            value={filters.player}
            placeholder="Name or SteamID64   ( / )"
            inputRef={searchRef}
            onCommit={(v) => {
              onChange({ player: v.trim() });
            }}
          />
        </div>
        <SelectField
          label="Kind"
          value={filters.kind}
          onChange={(v) => {
            onChange({ kind: v as HighlightKindTag | '' });
          }}
        >
          <option value="">Any kind</option>
          {HIGHLIGHT_FILTER_TAGS.map((k) => (
            <option key={k} value={k}>
              {KIND_TAG_LABEL[k]}
            </option>
          ))}
        </SelectField>
        <DebouncedInput
          label="Min score"
          type="number"
          min={0}
          max={100}
          value={filters.minScore === null ? '' : String(filters.minScore)}
          placeholder="0–100"
          onCommit={(v) => {
            const n = v.trim() === '' ? null : Number(v);
            onChange({
              minScore: n !== null && Number.isFinite(n) ? Math.min(100, Math.max(0, n)) : null,
            });
          }}
        />
        <SelectField
          label="Telemetry"
          value={filters.verified}
          onChange={(v) => {
            onChange({ verified: v as QueueFilters['verified'] });
          }}
        >
          <option value="any">Any</option>
          <option value="yes">Verified only</option>
          <option value="no">Unverified only</option>
        </SelectField>
        <SelectField
          label="File hash"
          value={filters.integrity}
          onChange={(v) => {
            onChange({ integrity: v as QueueFilters['integrity'] });
          }}
        >
          <option value="">Any</option>
          <option value="pending">Check pending</option>
          <option value="verified">Hash verified</option>
          <option value="mismatch">Mismatch (quarantined)</option>
          <option value="error">Check failed</option>
        </SelectField>
        <DebouncedInput
          label="From (UTC)"
          type="date"
          value={filters.from}
          onCommit={(v) => {
            onChange({ from: v });
          }}
        />
        <DebouncedInput
          label="To (UTC)"
          type="date"
          value={filters.to}
          onCommit={(v) => {
            onChange({ to: v });
          }}
        />
        <div className="field field-clear">
          <Button
            variant="ghost"
            disabled={count === 0}
            icon={<X size={14} aria-hidden />}
            onClick={onClear}
          >
            Clear{count > 0 ? ` (${count})` : ''}
          </Button>
        </div>
      </div>
    </section>
  );
}
