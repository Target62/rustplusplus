import type { LiveMatch, LiveTeam } from '../lib/contracts';
import { formatLabel, formatTime, hubLabel } from '../lib/format';
import { cx } from './ui';

/**
 * Two-team scoreboard used on Home (compact) and Tournament (large).
 *
 * ADR-0012: shows public match state only (teams, score, round). Players-alive counts and
 * other enemy information are never shown, even if a payload carries them.
 */
export function LiveScore({ match, size = 'md' }: { match: LiveMatch; size?: 'md' | 'lg' }) {
  const [a, b] = match.teams;
  const extra = match.teams.slice(2);
  // Red vs blue (brief §1): your clan is red and the opponent blue; with no own clan known, the
  // first listed side is the red team.
  const bIsOwn = b !== undefined && b.team_key === match.own_team_key;
  return (
    <div className={cx('livescore', `livescore--${size}`)}>
      <div className="livescore__meta">
        <span className="livescore__chip">{formatLabel(match.format)}</span>
        <span className="livescore__chip">{hubLabel(match.region)}</span>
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
            side={bIsOwn ? 'blue' : 'red'}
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
            side={bIsOwn ? 'red' : 'blue'}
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
  side,
}: {
  team: LiveTeam;
  own: boolean;
  align: 'left' | 'right';
  lead: boolean;
  side: 'red' | 'blue';
}) {
  return (
    <div
      className={cx(
        'team',
        `team--${align}`,
        `team--${side}`,
        own && 'team--own',
        lead && 'team--lead',
      )}
    >
      <span className="team__side" aria-hidden />
      <span className="team__name" title={team.name}>
        <span className="team__label">{team.name}</span>
      </span>
      {own && (
        <span className="team__sub">
          <span className="team__you">You</span>
        </span>
      )}
    </div>
  );
}
