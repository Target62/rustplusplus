import type { Region, TeamFormat } from '../../lib/contracts';
import { hubLabel } from '../../lib/format';
import { FORMAT_BANNERS, MAP_ART, MAP_LABEL, brandAsset, mapArtKey } from './assets';
import { Crown } from './Crown';

/** "1v1 Solos", "2v2 Duos", "5v5 Quintet", "8v8"; null for `other`. */
export function formatName(format: TeamFormat): string | null {
  if (format === 'other') return null;
  const b = FORMAT_BANNERS[format];
  return b.name === format ? format : `${format} ${b.name}`;
}

/**
 * Header art for a live match or a match clip (brief §4), ported from apps/admin's FormatBanner.
 *
 * * When the match's `map` (F-19, reported by the game server) names a map we have CSL art for
 *   (Gobi, Boulderfields, Deadmans), the map art is shown.
 * * Otherwise the league format banner is shown (1v1 Solos, 2v2 Duos, 5v5 Quintet, 8v8). A
 *   reported map without art is still named in the text, because it is real data; the 5v5 and
 *   8v8 banners are format banners, not map claims. The map is never guessed.
 * * `other` format with no known map renders nothing.
 *
 * The art is decorative (`alt=""`); format, map and hub are real text in the display face. The
 * image is lazy and async-decoded, so it costs nothing until it is on screen.
 */
export function FormatBanner({
  format,
  region,
  map,
  compact = false,
}: {
  format: TeamFormat;
  region?: Region;
  map?: string | null;
  compact?: boolean;
}) {
  const key = mapArtKey(map);
  const name = formatName(format);
  if (!key && format === 'other') return null;
  const reportedMap = key ? MAP_LABEL[key] : map?.trim() || null;
  const title = name ?? reportedMap;
  const sub = [name ? reportedMap : null, region ? hubLabel(region) : null]
    .filter(Boolean)
    .join(' · ');
  const src = key ? MAP_ART[key] : format === 'other' ? null : FORMAT_BANNERS[format].file;
  if (!src) return null;
  return (
    <div
      className={compact ? 'format-banner format-banner--compact' : 'format-banner'}
      data-format={format}
      data-map={key ?? undefined}
    >
      <img
        src={brandAsset(src)}
        alt=""
        width={key ? 1376 : 2048}
        height={key ? 768 : 683}
        loading="lazy"
        decoding="async"
        draggable={false}
      />
      <p className="format-banner__label">
        <span className="format-banner__name">
          <Crown size={compact ? 14 : 18} />
          {title}
        </span>
        {sub ? <span className="format-banner__sub">{sub}</span> : null}
      </p>
    </div>
  );
}
