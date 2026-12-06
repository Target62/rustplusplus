/**
 * DEV FIXTURES ONLY. Game rules the generated highlights must respect (F-09c), plus a validator
 * the tests run over the whole fixture world.
 *
 * Rules (a match is `format` = NvN, each side has `size` players):
 *  - a team wipe kills the whole enemy team, so `team_size == size` and `size >= 2`
 *    (in 1v1 a "wipe" is just a kill);
 *  - a clutch is a last-alive player against `opponents` enemies: `1 <= opponents <= size` and it
 *    needs a team to be the last alive of, so `size >= 2`;
 *  - a multi-kill within one round kills at most the enemy team: `2 <= count <= size`;
 *  - titles come from the kinds (a "Triple kill" title needs a `multi_kill` of 3).
 */
import type { HighlightKind, TeamFormat } from '../api/contracts';

/** Players per side. `other` is treated as a 5-player side. */
export function teamSize(format: TeamFormat): number {
  switch (format) {
    case '1v1':
      return 1;
    case '2v2':
      return 2;
    case '8v8':
      return 8;
    case '5v5':
    case 'other':
      return 5;
  }
}

/** Violations of the game rules for `kinds` in a match of `format` (empty = consistent). */
export function kindViolations(kinds: HighlightKind[], format: TeamFormat): string[] {
  const size = teamSize(format);
  const out: string[] = [];
  for (const k of kinds) {
    switch (k.type) {
      case 'clutch':
        if (size < 2) out.push(`clutch is impossible in ${format}`);
        if (k.opponents < 1 || k.opponents > size) {
          out.push(`clutch opponents ${k.opponents} outside 1..${size} in ${format}`);
        }
        break;
      case 'team_wipe':
        if (size < 2) out.push(`team wipe is impossible in ${format}`);
        if (k.team_size !== size) out.push(`team wipe size ${k.team_size} != ${size} in ${format}`);
        break;
      case 'multi_kill':
        if (k.count < 2 || k.count > size) {
          out.push(`multi-kill ${k.count} outside 2..${size} in ${format}`);
        }
        break;
      default:
        break;
    }
  }
  return out;
}

const MULTI: Record<number, string> = {
  2: 'Double kill',
  3: 'Triple kill',
  4: 'Quad kill',
  5: 'Penta kill',
};

function kindTitle(k: HighlightKind): string {
  switch (k.type) {
    case 'multi_kill':
      return MULTI[k.count] ?? `${k.count}K multi-kill`;
    case 'clutch':
      return `1v${k.opponents} clutch`;
    case 'team_wipe':
      return 'Team wipe';
    case 'kill_streak':
      return `${k.count} kill streak`;
    case 'long_shot':
      return `${Math.round(k.distance_m)} m long shot`;
    case 'headshot':
      return 'Headshot';
    case 'round_win':
      return 'Round winner';
    case 'match_win':
      return 'Match winner';
    case 'kill':
      return 'Kill';
    case 'manual':
      return 'Manual clip';
    case 'unknown':
      return 'Highlight';
  }
}

/** Title derived from the kinds: the headline kind, plus a clutch suffix when it is not the headline. */
export function titleFor(kinds: HighlightKind[]): string {
  const [head, ...rest] = kinds;
  if (!head) return 'Highlight';
  const clutch = rest.find((k) => k.type === 'clutch');
  return clutch && head.type !== 'clutch'
    ? `${kindTitle(head)} · ${kindTitle(clutch)}`
    : kindTitle(head);
}

/** Highlight templates, each valid for the sizes it returns kinds for (null = not applicable). */
export const KIND_TEMPLATES: ((size: number) => HighlightKind[] | null)[] = [
  (s) =>
    s >= 2
      ? [
          { type: 'multi_kill', count: Math.min(s, 3) },
          { type: 'clutch', opponents: Math.min(s, 3) },
        ]
      : null,
  (s) => (s >= 2 ? [{ type: 'multi_kill', count: 2 }] : null),
  (s) => (s >= 2 ? [{ type: 'team_wipe', team_size: s }] : null),
  () => [{ type: 'long_shot', distance_m: 212.5 }, { type: 'headshot' }],
  () => [{ type: 'kill_streak', count: 6 }],
  (s) => (s >= 2 ? [{ type: 'clutch', opponents: Math.min(s, 2) }, { type: 'round_win' }] : null),
  (s) =>
    s >= 2
      ? [
          { type: 'multi_kill', count: Math.min(s, 4) },
          { type: 'headshot' },
          { type: 'long_shot', distance_m: 96 },
        ]
      : null,
  () => [{ type: 'manual' }],
  () => [{ type: 'headshot' }],
  () => [{ type: 'kill' }, { type: 'round_win' }],
];

/** The n-th applicable template for a match of `format` (never returns an invalid combination). */
export function kindsFor(n: number, format: TeamFormat): HighlightKind[] {
  const size = teamSize(format);
  for (let i = 0; i < KIND_TEMPLATES.length; i += 1) {
    const t = KIND_TEMPLATES[(n + i) % KIND_TEMPLATES.length];
    const kinds = t?.(size) ?? null;
    if (kinds) return kinds;
  }
  return [{ type: 'kill' }];
}
