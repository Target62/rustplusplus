import { useState } from 'react';
import { Link } from 'react-router-dom';
import { ShieldAlert } from 'lucide-react';
import { useMatches, useTournaments } from '../../api/queries';
import { EmptyState, ErrorState, PageHeader, SkeletonRows } from '../../components/ui';
import { formatWhen, hubCode } from '../../lib/format';

export function TournamentsPage() {
  const tq = useTournaments();
  const [tournament, setTournament] = useState('');
  const [status, setStatus] = useState('');
  const mq = useMatches({ tournament: tournament || undefined, status: status || undefined });

  return (
    <div className="page">
      <PageHeader
        title="Tournaments"
        subtitle="League tournaments and matches known to the backend"
      />
      <p className="notice" role="note">
        <ShieldAlert size={14} aria-hidden /> Staff only: live scores and match status shown here
        are not shown to players during a round (ADR-0012).
      </p>
      <div className="two-col">
        <section className="panel" aria-labelledby="t-h">
          <h2 id="t-h">Tournaments</h2>
          {tq.isPending ? (
            <SkeletonRows rows={4} cols={2} />
          ) : tq.isError ? (
            <ErrorState
              error={tq.error}
              onRetry={() => {
                void tq.refetch();
              }}
            />
          ) : tq.data.items.length === 0 ? (
            <EmptyState
              compact
              title="No tournaments yet"
              hint="They are created when matches start."
            />
          ) : (
            <ul className="list-select">
              <li>
                <button
                  className={tournament === '' ? 'on' : undefined}
                  aria-pressed={tournament === ''}
                  onClick={() => {
                    setTournament('');
                  }}
                >
                  <span>All tournaments</span>
                </button>
              </li>
              {tq.data.items.map((t) => (
                <li key={t.id}>
                  <button
                    className={tournament === t.id ? 'on' : undefined}
                    aria-pressed={tournament === t.id}
                    onClick={() => {
                      setTournament(t.id);
                    }}
                  >
                    <span>{t.name}</span>
                    <span className="muted">
                      {t.match_count} match{t.match_count === 1 ? '' : 'es'}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>
        <section className="panel panel-grow" aria-labelledby="m-h">
          <div className="panel-head">
            <h2 id="m-h">Matches</h2>
            <div className="field inline">
              <label htmlFor="m-status">Status</label>
              <select
                id="m-status"
                value={status}
                onChange={(e) => {
                  setStatus(e.target.value);
                }}
              >
                <option value="">All</option>
                <option value="live">Live</option>
                <option value="ended">Ended</option>
              </select>
            </div>
          </div>
          {mq.isPending ? (
            <SkeletonRows rows={6} cols={5} />
          ) : mq.isError ? (
            <ErrorState
              error={mq.error}
              onRetry={() => {
                void mq.refetch();
              }}
            />
          ) : mq.data.items.length === 0 ? (
            <EmptyState
              title="No matches yet"
              hint="Matches appear when a registered server reports telemetry."
            />
          ) : (
            <div className="table-wrap flat">
              <table className="data-table">
                <caption className="sr-only">Matches</caption>
                <thead>
                  <tr>
                    <th scope="col">Match</th>
                    <th scope="col">Format</th>
                    <th scope="col">Tournament</th>
                    <th scope="col">Status</th>
                    <th scope="col">Started (UTC)</th>
                    <th scope="col" className="num">
                      Clips
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {mq.data.items.map((m) => (
                    <tr key={m.id}>
                      <td>
                        <span className="cell-main">
                          {m.teams.length > 0
                            ? m.teams.length === 2 && m.teams[0] && m.teams[1]
                              ? `${m.teams[0].name} ${m.teams[0].score} – ${m.teams[1].score} ${m.teams[1].name}`
                              : m.teams.map((t) => `${t.name} ${t.score}`).join(' · ')
                            : (m.external_ref ?? m.id.slice(0, 8))}
                        </span>
                        {m.external_ref ? (
                          <span className="sub steamid">{m.external_ref}</span>
                        ) : null}
                      </td>
                      <td>
                        {m.format} · {hubCode(m.region)}
                      </td>
                      <td>{m.tournament_name ?? <span className="muted">—</span>}</td>
                      <td>
                        <span
                          className={`status ${m.status === 'live' ? 'status-live' : 'status-unknown'}`}
                        >
                          {m.status === 'live' ? 'Live' : 'Ended'}
                        </span>
                      </td>
                      <td>{formatWhen(m.started_at)}</td>
                      <td className="num">
                        {m.clip_count > 0 ? (
                          <Link to={`/?match=${m.id}`}>{m.clip_count}</Link>
                        ) : (
                          <span className="muted">0</span>
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>
      </div>
    </div>
  );
}
