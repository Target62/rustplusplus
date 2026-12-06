/**
 * The CSL art copy step (vite.config.ts `cslBrandAssets`) and the images the UI references must
 * agree, every source must exist in assets/brand/csl and stay <= 400 KB (brief §8).
 */
import { existsSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { BRAND_ASSETS, MAX_ART_BYTES } from '../../../vite.config';
import { FORMAT_BANNERS, LEAGUE_BACKGROUND, MAP_ART, OPERATOR_ART } from './assets';
import { TIER_ART } from './TierBadge';

// `pnpm test` runs in apps/desktop; the art lives at the repository root.
const repoArt = (rel: string) => join(process.cwd(), '..', '..', 'assets', 'brand', 'csl', rel);

describe('brand assets', () => {
  const used = [
    LEAGUE_BACKGROUND,
    OPERATOR_ART,
    ...Object.values(FORMAT_BANNERS).map((b) => b.file),
    ...Object.values(MAP_ART),
    ...Object.values(TIER_ART),
  ];

  it('every image the UI references is copied by the build step', () => {
    for (const name of used) expect(Object.keys(BRAND_ASSETS)).toContain(name);
  });

  it('every copied file exists in assets/brand/csl and is a WebP <= 400 KB', () => {
    expect(MAX_ART_BYTES).toBe(400 * 1024);
    for (const from of Object.values(BRAND_ASSETS)) {
      const file = repoArt(from);
      expect(existsSync(file), from).toBe(true);
      expect(from.endsWith('.webp')).toBe(true);
      expect(statSync(file).size, from).toBeLessThanOrEqual(MAX_ART_BYTES);
    }
  });

  it('the copied files are git-ignored, never committed twice', () => {
    const ignore = readFileSync(join(process.cwd(), '.gitignore'), 'utf8');
    expect(ignore).toMatch(/^public\/brand\/?$/m);
  });
});
