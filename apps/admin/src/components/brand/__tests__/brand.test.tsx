import { describe, expect, it } from 'vitest';
import { existsSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { render, screen } from '@testing-library/react';
import { BRAND_ASSETS } from '../../../../vite.config';
import { FORMAT_BANNERS, LOGIN_BACKGROUND, OPERATOR_ART, brandAsset } from '../assets';
import { Crown, TopClipMark } from '../Crown';
import { FormatBanner, commonFormat } from '../FormatBanner';
import {
  LADDER_TIERS,
  TIER_ART,
  TIER_LABEL,
  TierBadge,
  parseLadderTier,
  type LadderTier,
} from '../TierBadge';

// `pnpm test` runs in apps/admin; the art lives at the repository root.
const repoArt = (rel: string) => join(process.cwd(), '..', '..', 'assets', 'brand', 'csl', rel);
const base = import.meta.env.BASE_URL;

describe('TierBadge: CSL ladder tiers only', () => {
  it('knows exactly the seven ladder tiers, in ladder order', () => {
    expect(LADDER_TIERS).toEqual([
      'wood',
      'bronze',
      'silver',
      'gold',
      'diamond',
      'godly',
      'demonic',
    ]);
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
      expect(screen.getByText(TIER_LABEL[tier])).toBeInTheDocument();
      expect(screen.getByTitle(`${TIER_LABEL[tier]} tier`)).toBeInTheDocument();
    },
  );

  it.each(['diamond', 'godly'] as LadderTier[])(
    '%s has no art yet (F-20): text chip, no invented badge',
    (tier) => {
      const { container } = render(<TierBadge tier={tier} />);
      expect(container.querySelector('img')).toBeNull();
      expect(container.querySelector('.tier-chip')).toHaveTextContent(TIER_LABEL[tier]);
      expect(TIER_ART[tier]).toBeUndefined();
    },
  );

  it('renders nothing when the data has no tier', () => {
    expect(render(<TierBadge tier={null} />).container).toBeEmptyDOMElement();
    expect(render(<TierBadge tier={undefined} />).container).toBeEmptyDOMElement();
  });

  it('parses known tiers leniently and never guesses unknown ones', () => {
    expect(parseLadderTier('Demonic')).toBe('demonic');
    expect(parseLadderTier(' GODLY ')).toBe('godly');
    expect(parseLadderTier('platinum')).toBeNull();
    expect(parseLadderTier('')).toBeNull();
    expect(parseLadderTier(95)).toBeNull(); // a score is not a tier
    expect(parseLadderTier(null)).toBeNull();
  });
});

describe('FormatBanner', () => {
  it.each([
    ['1v1', '1v1 Solos', 'banner-1v1-solos.webp'],
    ['2v2', '2v2 Duos', 'banner-2v2-duos.webp'],
    ['5v5', '5v5 Quintet', 'banner-5v5-quintet-deadmans.webp'],
    ['8v8', '8v8', 'banner-8v8-boulderfields.webp'],
  ] as const)('%s -> "%s" with %s', (format, name, file) => {
    const { container } = render(<FormatBanner format={format} region="na" />);
    expect(screen.getByText(name)).toBeInTheDocument();
    expect(screen.getByText('NA hub')).toBeInTheDocument();
    const img = container.querySelector('img');
    expect(img).toHaveAttribute('src', `${base}brand/${file}`);
    expect(img).toHaveAttribute('alt', '');
    expect(img).toHaveAttribute('loading', 'lazy');
  });

  it('renders nothing for an unknown format', () => {
    expect(render(<FormatBanner format="other" />).container).toBeEmptyDOMElement();
  });

  it('commonFormat only returns a format every item agrees on', () => {
    expect(commonFormat(['2v2', '2v2'])).toBe('2v2');
    expect(commonFormat(['2v2', '5v5'])).toBeNull();
    expect(commonFormat(['2v2', undefined])).toBeNull();
    expect(commonFormat(['other'])).toBeNull();
    expect(commonFormat([])).toBeNull();
  });
});

describe('Crown', () => {
  it('is decorative by default and an image when labelled', () => {
    const { container } = render(<Crown />);
    expect(container.querySelector('svg')).toHaveAttribute('aria-hidden', 'true');
    render(<TopClipMark />);
    expect(screen.getByRole('img', { name: 'Top clip' })).toBeInTheDocument();
  });
});

describe('brand assets', () => {
  const used = [
    LOGIN_BACKGROUND,
    OPERATOR_ART,
    ...Object.values(FORMAT_BANNERS).map((b) => b.file),
    ...Object.values(TIER_ART),
  ];

  it('every image the UI references is copied by the build step', () => {
    for (const name of used) expect(Object.keys(BRAND_ASSETS)).toContain(name);
    expect(brandAsset('x.webp')).toBe(`${base}brand/x.webp`);
  });

  it('every copied file exists in assets/brand/csl and is a WebP <= 400 KB', () => {
    for (const from of Object.values(BRAND_ASSETS)) {
      const file = repoArt(from);
      expect(existsSync(file), from).toBe(true);
      expect(from.endsWith('.webp')).toBe(true);
      expect(statSync(file).size, from).toBeLessThanOrEqual(400 * 1024);
    }
  });

  it('no map art is used while the contracts carry no map (F-19)', () => {
    expect(Object.values(BRAND_ASSETS).some((f) => f.startsWith('maps/'))).toBe(false);
  });
});
