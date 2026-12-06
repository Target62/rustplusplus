import type { LiveMatch, LiveTeam } from '../lib/contracts';
import { formatLabel, formatTime, regionLabel } from '../lib/format';
import { cx } from './ui';

function AlivePips({ team }: { team: LiveTeam }) {
  const size = Math.min(team.size, 16);
  return (
    <span className="pips" role="img" aria-label={`${team.alive} of ${team.size} alive`}>
      {Array.from({ length: size }, (_, i) => (
        <span key={i} className={cx('pip', i < team.alive && 'is-alive')} />
      ))}
    </span>
  );
}

/** Two-team scoreboard used on Home (compact) and Tournament (large). */
export function LiveScore({ match, size = 'md' }: { match: LiveMatch; size?: 'md' | 'lg' }) {
  const [a, b] = match.teams;
  const extra = match.teams.slice(2);
  return (
    <div className={cx('livescore', `livescore--${size}`)}>
      <div className="livescore__meta">
        <span className="livescore__chip">{formatLabel(match.format)}</span>
        <span className="livescore__chip">{regionLabel(match.region)}</span>
        {match.round !== null && (
          <span className="livescore__chip livescore__chip--round">Round {match.round}</span>
        )}
        <span className="livescore__since subtle">Started {formatTime(match.started_at)}</span>
      </div>
      {a && b && (
        <div className="livescore__teams">
          <TeamSide
            team={a}
            own={a.team_key === match.own_team_key}
            align="left"
            lead={a.score > b.score}
          />
          <div
            className="livescore__score display tabular"
            aria-label={`${a.name} ${a.score}, ${b.name} ${b.score}`}
          >
            <span className={cx(a.score > b.score && 'is-lead')}>{a.score}</span>
            <span className="livescore__dash">:</span>
            <span className={cx(b.score > a.score && 'is-lead')}>{b.score}</span>
          </div>
          <TeamSide
            team={b}
            own={b.team_key === match.own_team_key}
            align="right"
            lead={b.score > a.score}
          />
        </div>
      )}
      {extra.length > 0 && (
        <ul className="livescore__extra">
          {extra.map((t) => (
            <li key={t.team_key}>
              {t.name} <span className="tabular">{t.score}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function TeamSide({
  team,
  own,
  align,
  lead,
}: {
  team: LiveTeam;
  own: boolean;
  align: 'left' | 'right';
  lead: boolean;
}) {
  return (
    <div className={cx('team', `team--${align}`, own && 'team--own', lead && 'team--lead')}>
      <span className="team__name" title={team.name}>
        <span className="team__label">{team.name}</span>
      </span>
      <span className="team__sub">
        <AlivePips team={team} />
        {own && <span className="team__you">You</span>}
      </span>
    </div>
  );
}
