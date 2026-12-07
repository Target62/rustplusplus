import { AlertTriangle } from 'lucide-react';
import type { EngineStateSummary, HighlightEngineCounters } from '../../api/contracts';
import { useServers, useTelemetryStats } from '../../api/queries';
import { RequireAdmin } from '../../auth/RoleGate';
import { EmptyState, ErrorState, LoadingBlock, PageHeader } from '../../components/ui';
import { formatAge } from '../../lib/age';
import { shortId } from '../../lib/format';

export function TelemetryPage() {
  return (
    <RequireAdmin>
      <TelemetryInner />
    </RequireAdmin>
  );
}

const COLUMNS: { key: keyof HighlightEngineCounters; label: string; hint: string }[] = [
  { key: 'received', label: 'Received', hint: 'Events handed to the engine' },
  { key: 'accepted', label: 'Accepted', hint: 'Events accepted into the reorder buffer' },
  {
    key: 'ignored_stale',
    label: 'Ignored (stale)',
    hint: 'Older than the max event age at receive time; their highlights are lost',
  },
  {
    key: 'ignored_clock',
    label: 'Ignored (clock)',
    hint: 'Timestamp implausibly far from the batch receive time',
  },
  { key: 'ignored_late', label: 'Ignored (late)', hint: 'Behind the processing frontier' },
  { key: 'ignored_duplicate', label: 'Ignored (duplicate)', hint: 'Event id already seen' },
  {
    key: 'ignored_outside_match',
    label: 'Ignored (no match)',
    hint: 'Kill events outside an active match',
  },
  { key: 'pending', label: 'Pending', hint: 'Highlights not yet final' },
];

/** Counters whose growth means lost data; highlighted when non-zero. */
const ALERTING: ReadonlySet<keyof HighlightEngineCounters> = new Set([
  'ignored_stale',
  'ignored_clock',
]);

const STATE_FIELDS: { key: keyof EngineStateSummary; label: string }[] = [
  { key: 'servers', label: 'Servers' },
  { key: 'matches', label: 'Matches' },
  { key: 'ended_matches', label: 'Ended matches' },
  { key: 'scrims', label: 'Scrims' },
  { key: 'players', label: 'Players' },
  { key: 'pending', label: 'Pending highlights' },
  { key: 'buffered', label: 'Buffered events' },
  { key: 'dedupe_ids', label: 'Dedupe ids' },
  { key: 'bound_match_ids', label: 'Bound match ids' },
  { key: 'floors', label: 'Floors' },
];

const n = (v: number) => v.toLocaleString('en-US');

function Cells({ c }: { c: HighlightEngineCounters }) {
  return (
    <>
      {COLUMNS.map((col) => (
        <td
          key={col.key}
          className={ALERTING.has(col.key) && c[col.key] > 0 ? 'num engine-flag' : 'num'}
        >
          {n(c[col.key])}
        </td>
      ))}
    </>
  );
}

function TelemetryInner() {
  const q = useTelemetryStats();
  const servers = useServers();
  const names = new Map((servers.data ?? []).map((s) => [s.server_id, s.name]));
  const engineState = q.data?.state ?? null;
  const lost = q.data ? q.data.totals.ignored_stale + q.data.totals.ignored_clock : 0;
  return (
    <div className="page">
      <PageHeader
        title="Engine health"
        subtitle="Highlight-engine ingest counters per game server (this API instance, since the engine was created)"
      />
      {q.isPending ? (
        <LoadingBlock label="Loading engine stats…" />
      ) : q.isError ? (
        <ErrorState
          error={q.error}
          onRetry={() => {
            void q.refetch();
          }}
        />
      ) : q.data === null ? (
        <EmptyState
          title="Highlight engine not attached"
          hint="This API instance runs without a highlight engine, so there are no counters to show."
        />
      ) : (
        <>
          <p className="muted small">
            Events older than {formatAge(q.data.max_event_age_ms)} (<code>max_event_age_ms</code> ={' '}
            {n(q.data.max_event_age_ms)}) at receive time are dropped as stale.
          </p>
          {lost > 0 ? (
            <div className="warning-box" role="status">
              <AlertTriangle size={16} aria-hidden />
              <p>
                <strong>Telemetry is being dropped.</strong> {n(q.data.totals.ignored_stale)} stale
                and {n(q.data.totals.ignored_clock)} clock-skewed events were ignored. A dropped
                match start loses that match&apos;s highlights.
              </p>
            </div>
          ) : null}
          {q.data.expired_matches != null ? (
            q.data.expired_matches > 0 ? (
              <div className="warning-box" role="status">
                <AlertTriangle size={16} aria-hidden />
                <p>
                  <strong>
                    {n(q.data.expired_matches)} expired{' '}
                    {q.data.expired_matches === 1 ? 'match' : 'matches'}.
                  </strong>{' '}
                  Expired matches are closed after 6 hours without events. The game-server plugin
                  stopped sending before the match ended.
                </p>
              </div>
            ) : (
              <p className="muted small">
                Expired matches: 0 (matches closed after 6 hours without events).
              </p>
            )
          ) : null}
          <div className="table-wrap">
            <table className="data-table">
              <caption className="sr-only">Highlight engine counters per game server</caption>
              <thead>
                <tr>
                  <th scope="col">Server</th>
                  {COLUMNS.map((c) => (
                    <th key={c.key} scope="col" className="num" title={c.hint}>
                      {c.label}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {q.data.servers.length === 0 ? (
                  <tr>
                    <td colSpan={COLUMNS.length + 1} className="muted">
                      No game server has sent telemetry to this instance yet.
                    </td>
                  </tr>
                ) : (
                  q.data.servers.map((s) => (
                    <tr key={s.server_id}>
                      <th scope="row" title={s.server_id}>
                        {names.get(s.server_id) ?? shortId(s.server_id)}
                      </th>
                      <Cells c={s} />
                    </tr>
                  ))
                )}
              </tbody>
              <tfoot>
                <tr>
                  <th scope="row">Total</th>
                  <Cells c={q.data.totals} />
                </tr>
              </tfoot>
            </table>
          </div>
          {engineState ? (
            <section aria-labelledby="engine-state-h">
              <h2 id="engine-state-h">Engine state</h2>
              <p className="muted small">Current in-memory sizes, summed over servers.</p>
              <dl className="engine-state">
                {STATE_FIELDS.map((f) => (
                  <div key={f.key}>
                    <dt>{f.label}</dt>
                    <dd className="num">{n(engineState[f.key])}</dd>
                  </div>
                ))}
              </dl>
            </section>
          ) : null}
        </>
      )}
    </div>
  );
}
