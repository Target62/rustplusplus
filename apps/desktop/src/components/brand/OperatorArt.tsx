import { OPERATOR_ART, brandAsset } from './assets';

/**
 * CSL operator art for empty states (brief §3/§8): a lazy WebP over a static ember glow. No
 * particles and no animation, so an empty screen costs nothing while the game runs. Decorative.
 */
export function OperatorArt({ compact = false }: { compact?: boolean }) {
  return (
    <div className={compact ? 'operator-art operator-art--compact' : 'operator-art'} aria-hidden>
      <img
        src={brandAsset(OPERATOR_ART)}
        alt=""
        width={1024}
        height={768}
        loading="lazy"
        decoding="async"
        draggable={false}
      />
    </div>
  );
}
