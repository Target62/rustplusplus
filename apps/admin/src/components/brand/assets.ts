import type { TeamFormat } from '../../api/contracts';

/**
 * URLs of the CSL artwork copied into `public/brand/` by `cslBrandAssets()` in vite.config.ts
 * (source: assets/brand/csl, owned by CSL). Every name used here must be in that plugin's
 * BRAND_ASSETS allowlist (asserted by brandAssets.test.ts).
 */
export function brandAsset(name: string): string {
  return `${import.meta.env.BASE_URL}brand/${name}`;
}

export const LOGIN_BACKGROUND = 'league-background.webp';
export const OPERATOR_ART = 'csl-operator.webp';

/** Supported league formats and their banner (brief §4). `other` has no banner. */
export const FORMAT_BANNERS: Record<
  Exclude<TeamFormat, 'other'>,
  { name: string; file: string }
> = {
  '1v1': { name: 'Solos', file: 'banner-1v1-solos.webp' },
  '2v2': { name: 'Duos', file: 'banner-2v2-duos.webp' },
  '5v5': { name: 'Quintet', file: 'banner-5v5-quintet-deadmans.webp' },
  '8v8': { name: '8v8', file: 'banner-8v8-boulderfields.webp' },
};
