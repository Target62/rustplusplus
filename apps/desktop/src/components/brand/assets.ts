import type { TeamFormat } from '../../lib/contracts';

/**
 * URLs of the CSL artwork copied into `public/brand/` by `cslBrandAssets()` in vite.config.ts
 * (source: assets/brand/csl, owned by CSL). Every name used here must be in that plugin's
 * BRAND_ASSETS allowlist (asserted by brandAssets.node.test.ts). Same origin as the app, so the
 * Tauri CSP (`img-src 'self'`) holds and nothing is fetched from the network.
 */
export function brandAsset(name: string): string {
  return `${import.meta.env.BASE_URL}brand/${name}`;
}

export const LEAGUE_BACKGROUND = 'league-background.webp';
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

/**
 * Map art (brief §4), keyed by the normalised map name. Shown only when a match's `map` (F-19,
 * reported by the game server) names one of these maps; anything else gets the format banner.
 */
export const MAP_ART = {
  gobi: 'map-gobi.webp',
  boulderfields: 'map-boulderfields.webp',
  deadmans: 'map-deadmans.webp',
} as const;
export type MapKey = keyof typeof MAP_ART;

export const MAP_LABEL: Record<MapKey, string> = {
  gobi: 'Gobi',
  boulderfields: 'Boulderfields',
  deadmans: 'Deadmans',
};

/**
 * The map we have art for, or null. Case-insensitive; spaces, `_`, `-` and apostrophes are
 * ignored ("Dead Man's" = "deadmans"). Never guesses: no substring or fuzzy matching, and a
 * missing or unknown name gives null.
 */
export function mapArtKey(map: string | null | undefined): MapKey | null {
  if (!map) return null;
  const k = map
    .trim()
    .toLowerCase()
    .replace(/[\s_'’-]+/g, '');
  return Object.hasOwn(MAP_ART, k) ? (k as MapKey) : null;
}
