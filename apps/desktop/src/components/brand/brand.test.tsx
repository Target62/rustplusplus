import { render, screen } from '@testing-library/react';
import { Clapperboard } from 'lucide-react';
import { describe, expect, it } from 'vitest';
import { ScoreBadge } from '../clipBits';
import { EmptyState } from '../ui';
import { MAP_ART, brandAsset, mapArtKey } from './assets';
import { Crown, TopClipMark } from './Crown';
import { FormatBanner, formatName } from './FormatBanner';
import {
  LADDER_TIERS,
  TIER_ART,
  TIER_LABEL,
  TierBadge,
  parseLadderTier,
  type LadderTier,
} from './TierBadge';

const base = import.meta.env.BASE_URL;

describe('TierBadge: CSL ladder tiers only (no data source yet, never rendered from scores)', () => {
  it('knows exactly the seven ladder tiers, in ladder order', () => {
    expect(LADDER_TIERS.map((t) => TIER_LABEL[t])).toEqual([
      'Wood',
      'Bronze',
      'Silver',
      'Gold',
      'Diamond',
      'Godly',
      'Demonic',
    ]);
  });

  it.each(['wood', 'bronze', 'silver', 'gold', 'demonic'] as LadderTier[])(
    'renders the CSL badge art for %s',
    (tier) => {
      const { container } = render(<TierBadge tier={tier} />);
      const img = container.querySelector('img');
      expect(img).toHaveAttribute('src', `${base}brand/ranks/rank-${tier}.webp`);
      expect(img).toHaveAttribute('alt', '');
      expect(img).toHaveAttribute('loading', 'lazy');
    },
  );

  it.each(['diamond', 'godly'] as LadderTier[])('%s has no art yet: text chip only', (tier) => {
    const { container } = render(<TierBadge tier={tier} />);
    expect(container.querySelector('img')).toBeNull();
    expect(container.querySelector('.tier-chip')).toHaveTextContent(TIER_LABEL[tier]);
    expect(TIER_ART[tier]).toBeUndefined();
  });

  it('renders nothing without a tier and never parses a score as a tier', () => {
    expect(render(<TierBadge tier={null} />).container).toBeEmptyDOMElement();
    expect(render(<TierBadge tier={undefined} />).container).toBeEmptyDOMElement();
    expect(parseLadderTier(' Demonic ')).toBe('demonic');
    expect(parseLadderTier('platinum')).toBeNull();
    expect(parseLadderTier(95)).toBeNull();
  });
});

describe('FormatBanner', () => {
  it.each([
    ['1v1', '1v1 Solos', 'banner-1v1-solos.webp'],
    ['2v2', '2v2 Duos', 'banner-2v2-duos.webp'],
    ['5v5', '5v5 Quintet', 'banner-5v5-quintet-deadmans.webp'],
    ['8v8', '8v8', 'banner-8v8-boulderfields.webp'],
  ] as const)('%s -> "%s" with %s when the map is unknown', (format, name, file) => {
    const { container } = render(<FormatBanner format={format} region="na" />);
    expect(screen.getByText(name)).toBeInTheDocument();
    expect(screen.getByText('NA hub')).toBeInTheDocument();
    const img = container.querySelector('img');
    expect(img).toHaveAttribute('src', `${base}brand/${file}`);
    expect(img).toHaveAttribute('alt', '');
    expect(img).toHaveAttribute('loading', 'lazy');
    expect(img).toHaveAttribute('decoding', 'async');
    expect(formatName(format)).toBe(name);
  });

  it('shows map art only when the reported map is one we have art for (F-19)', () => {
    const { container } = render(<FormatBanner format="8v8" region="eu" map="BOULDERFIELDS" />);
    expect(container.querySelector('img')).toHaveAttribute(
      'src',
      `${base}brand/map-boulderfields.webp`,
    );
    expect(container.querySelector('.format-banner')).toHaveAttribute('data-map', 'boulderfields');
    expect(screen.getByText('8v8')).toBeInTheDocument();
    expect(screen.getByText('Boulderfields · EU hub')).toBeInTheDocument();
  });

  it('falls back to the format banner for an unknown map, naming it but never guessing', () => {
    const { container } = render(<FormatBanner format="2v2" region="na" map="Procedural Map" />);
    expect(container.querySelector('img')).toHaveAttribute(
      'src',
      `${base}brand/banner-2v2-duos.webp`,
    );
    expect(container.querySelector('[data-map]')).toBeNull();
    expect(screen.getByText('Procedural Map · NA hub')).toBeInTheDocument();
  });

  it('matches map names case-insensitively and exactly', () => {
    expect(mapArtKey('gobi')).toBe('gobi');
    expect(mapArtKey('  Gobi ')).toBe('gobi');
    expect(mapArtKey("Dead Man's")).toBe('deadmans');
    expect(mapArtKey('Boulder_Fields')).toBe('boulderfields');
    expect(mapArtKey('gobi2')).toBeNull();
    expect(mapArtKey('Gobi Desert')).toBeNull();
    expect(mapArtKey('Procedural Map')).toBeNull();
    expect(mapArtKey('')).toBeNull();
    expect(mapArtKey(null)).toBeNull();
    expect(mapArtKey(undefined)).toBeNull();
    expect(mapArtKey('constructor')).toBeNull();
    expect(Object.keys(MAP_ART)).toEqual(['gobi', 'boulderfields', 'deadmans']);
  });

  it('renders nothing for an unknown format without a known map', () => {
    expect(render(<FormatBanner format="other" />).container).toBeEmptyDOMElement();
    expect(render(<FormatBanner format="other" map="Custom" />).container).toBeEmptyDOMElement();
    const { container } = render(<FormatBanner format="other" map="gobi" />);
    expect(container.querySelector('img')).toHaveAttribute('src', `${base}brand/map-gobi.webp`);
    expect(screen.getByText('Gobi')).toBeInTheDocument();
  });
});

describe('Crown and score badge', () => {
  it('is decorative by default and an image when labelled', () => {
    const { container } = render(<Crown />);
    expect(container.querySelector('svg')).toHaveAttribute('aria-hidden', 'true');
    render(<TopClipMark />);
    expect(screen.getByRole('img', { name: 'Top clip' })).toBeInTheDocument();
  });

  it('elite highlight scores carry the crown and say "top clip"; others do not', () => {
    const { container } = render(
      <>
        <ScoreBadge score={94.5} />
        <ScoreBadge score={60} />
      </>,
    );
    expect(
      screen.getByRole('img', { name: 'Highlight score 95 of 100, top clip' }),
    ).toBeInTheDocument();
    expect(screen.getByRole('img', { name: 'Highlight score 60 of 100' })).toBeInTheDocument();
    expect(container.querySelectorAll('.score__crown')).toHaveLength(1);
  });
});

describe('Empty states', () => {
  it('can show the CSL operator art (lazy, decorative) instead of the icon', () => {
    const { container } = render(
      <EmptyState icon={Clapperboard} title="Your highlights will live here" art="operator" />,
    );
    const img = container.querySelector('.operator-art img');
    expect(img).toHaveAttribute('src', brandAsset('csl-operator.webp'));
    expect(img).toHaveAttribute('loading', 'lazy');
    expect(img).toHaveAttribute('alt', '');
    expect(container.querySelector('.empty__icon')).toBeNull();
  });
});
