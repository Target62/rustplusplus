import { brandAsset } from './assets';

/**
 * CSL ladder tiers, "Seven tiers. One ladder." (brief §5). A tier is a seat band on the combined
 * ladder, not a score: these badges are for CSL ladder tiers ONLY and must never be derived from
 * highlight scores, clip quality or achievements.
 *
 * Data source: a player's tier may only come from the CSL directory adapter (`csl-telemetry`
 * `CslDirectory`). No desktop command or contract carries one today (`Me` has no tier), so this
 * component is not rendered anywhere yet; when the data is missing, render nothing (never guess a
 * tier). Ported from apps/admin so both apps show tiers identically once the data exists.
 */
export const LADDER_TIERS = [
  'wood',
  'bronze',
  'silver',
  'gold',
  'diamond',
  'godly',
  'demonic',
] as const;
export type LadderTier = (typeof LADDER_TIERS)[number];

export const TIER_LABEL: Record<LadderTier, string> = {
  wood: 'Wood',
  bronze: 'Bronze',
  silver: 'Silver',
  gold: 'Gold',
  diamond: 'Diamond',
  godly: 'Godly',
  demonic: 'Demonic',
};

/** Badge art supplied by CSL. Diamond and Godly have none yet (F-20): they render as a text chip. */
export const TIER_ART: Partial<Record<LadderTier, string>> = {
  wood: 'ranks/rank-wood.webp',
  bronze: 'ranks/rank-bronze.webp',
  silver: 'ranks/rank-silver.webp',
  gold: 'ranks/rank-gold.webp',
  demonic: 'ranks/rank-demonic.webp',
};

/** Lenient wire decoder: a known tier name (any case) or `null`. Unknown values are not guessed. */
export function parseLadderTier(v: unknown): LadderTier | null {
  if (typeof v !== 'string') return null;
  const t = v.trim().toLowerCase();
  return (LADDER_TIERS as readonly string[]).includes(t) ? (t as LadderTier) : null;
}

export function TierBadge({
  tier,
  size = 'sm',
}: {
  tier: LadderTier | null | undefined;
  size?: 'sm' | 'lg';
}) {
  if (!tier) return null;
  const label = TIER_LABEL[tier];
  const art = TIER_ART[tier];
  const cls = `tier tier-${tier}${size === 'lg' ? ' tier-lg' : ''}`;
  if (!art) {
    return (
      <span className={`${cls} tier-chip`} title={`${label} tier`}>
        {label}
      </span>
    );
  }
  return (
    <span className={cls} title={`${label} tier`}>
      <img
        className="tier-art"
        src={brandAsset(art)}
        alt=""
        width={128}
        height={124}
        loading="lazy"
        decoding="async"
      />
      <span>{label}</span>
    </span>
  );
}
