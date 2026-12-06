import type { Region, TeamFormat } from '../../api/contracts';
import { hubLabel } from '../../lib/format';
import { FORMAT_BANNERS, brandAsset } from './assets';
import { Crown } from './Crown';

/**
 * Format header for a view scoped to one league format (brief §4). The banner art is decorative
 * (its painted title is not read out); the format name is real text in the display face.
 *
 * Map art is deliberately not used: the match contracts carry no map yet (F-19), and we never
 * guess one. The 5v5 and 8v8 banners are the league's format banners, not map claims.
 * Renders nothing for `other` / unknown formats.
 */
export function FormatBanner({ format, region }: { format: TeamFormat; region?: Region }) {
  if (format === 'other') return null;
  const b = FORMAT_BANNERS[format];
  const name = b.name === format ? format : `${format} ${b.name}`;
  return (
    <div className="format-banner" data-format={format}>
      <img
        src={brandAsset(b.file)}
        alt=""
        width={2048}
        height={683}
        loading="lazy"
        decoding="async"
      />
      <p className="format-banner-label">
        <span className="format-banner-name">
          <Crown size={18} />
          {name}
        </span>
        {region ? <span className="format-banner-sub">{hubLabel(region)}</span> : null}
      </p>
    </div>
  );
}

/** The single known format shared by every item, or null (mixed, unknown or empty). */
export function commonFormat(
  formats: (TeamFormat | undefined)[],
): Exclude<TeamFormat, 'other'> | null {
  const first = formats[0];
  if (!first || first === 'other') return null;
  return formats.every((f) => f === first) ? first : null;
}
