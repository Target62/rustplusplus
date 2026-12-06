import type { ReactNode } from 'react';
import { RequireAdmin } from '../../auth/RoleGate';
import { useStorage } from '../../api/queries';
import { ErrorState, LoadingBlock, PageHeader } from '../../components/ui';
import { STATUS_LABEL, formatBytes } from '../../lib/format';
import { DailyBytesChart, HBarChart } from './charts';

function Tile({ label, value, sub }: { label: string; value: ReactNode; sub?: ReactNode }) {
  return (
    <div className="tile">
      <span className="tile-label">{label}</span>
      <span className="tile-value">{value}</span>
      {sub ? <span className="tile-sub">{sub}</span> : null}
    </div>
  );
}

export function StoragePage() {
  return (
    <RequireAdmin>
      <StorageInner />
    </RequireAdmin>
  );
}

function StorageInner() {
  const q = useStorage();
  return (
    <div className="page">
      <PageHeader
        title="Storage analytics"
        subtitle="Clip volume in cloud storage (uploaded clips)"
      />
      {q.isPending ? (
        <LoadingBlock label="Loading analytics…" />
      ) : q.isError ? (
        <ErrorState
          error={q.error}
          onRetry={() => {
            void q.refetch();
          }}
        />
      ) : (
        <>
          <div className="tiles">
            <Tile
              label="Stored"
              value={formatBytes(q.data.total_bytes)}
              sub={`${q.data.uploaded_clips.toLocaleString('en-US')} uploaded clips`}
            />
            <Tile
              label="All registered clips"
              value={q.data.total_clips.toLocaleString('en-US')}
              sub={`${(q.data.total_clips - q.data.uploaded_clips).toLocaleString('en-US')} not uploaded`}
            />
            <Tile
              label="Verified by telemetry"
              value={
                q.data.total_clips > 0
                  ? `${Math.round((q.data.verified_clips / q.data.total_clips) * 100)}%`
                  : '—'
              }
              sub={`${q.data.verified_clips.toLocaleString('en-US')} clips`}
            />
            <Tile
              label="Uploads"
              value={`${q.data.uploads_in_progress} active`}
              sub={`${q.data.uploads_aborted} aborted`}
            />
          </div>
          <div className="charts">
            <section className="panel panel-wide" aria-labelledby="day-h">
              <h2 id="day-h">Uploaded per day</h2>
              <p className="muted small">Bytes uploaded per UTC day, last 30 days</p>
              {q.data.by_day.length === 0 ? (
                <p className="muted">No uploads in the last 30 days.</p>
              ) : (
                <DailyBytesChart days={q.data.by_day} />
              )}
            </section>
            <section className="panel" aria-labelledby="st-h">
              <h2 id="st-h">By review status</h2>
              {q.data.by_review_status.length === 0 ? (
                <p className="muted">No clips yet.</p>
              ) : (
                <HBarChart
                  ariaLabel="Storage by review status"
                  data={q.data.by_review_status.map((s) => ({
                    key: s.review_status,
                    label: STATUS_LABEL[s.review_status],
                    value: s.bytes,
                    clips: s.clips,
                    className: `bar-${s.review_status}`,
                  }))}
                />
              )}
            </section>
            <section className="panel" aria-labelledby="us-h">
              <h2 id="us-h">Top uploaders</h2>
              {q.data.top_users.length === 0 ? (
                <p className="muted">No uploads yet.</p>
              ) : (
                <HBarChart
                  ariaLabel="Storage by user"
                  data={q.data.top_users.map((u) => ({
                    key: u.user_id,
                    label: u.display_name,
                    value: u.bytes,
                    clips: u.clips,
                  }))}
                />
              )}
            </section>
          </div>
        </>
      )}
    </div>
  );
}
