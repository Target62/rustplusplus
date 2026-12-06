import { copyFileSync, mkdirSync, statSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vitest/config';
import type { Plugin } from 'vite';
import react from '@vitejs/plugin-react';

const host = process.env.TAURI_DEV_HOST;
const here = dirname(fileURLToPath(import.meta.url));

/**
 * CSL brand art (owned by CSL, see assets/brand/csl/README.md). The single source of truth is the
 * repository's `assets/brand/csl/`; this step copies the files the desktop UI uses into
 * `public/brand/` (git-ignored) on every dev-server start and build, so nothing is duplicated in
 * git. Vite then serves/emits them as `/brand/<name>` (same origin: the Tauri CSP `img-src 'self'`
 * holds, no network request). Same allowlist approach as apps/admin.
 *
 * Map art is shown only when a match's `map` (F-19) names a map we have art for; the UI never
 * guesses one. Each file must stay <= 400 KB (brand brief §8); a missing or oversized file fails
 * the build.
 */
export const BRAND_ASSETS: Record<string, string> = {
  'league-background.webp': 'backgrounds/league-background.webp',
  'csl-operator.webp': 'characters/csl-operator.webp',
  'banner-1v1-solos.webp': 'banners/banner-1v1-solos.webp',
  'banner-2v2-duos.webp': 'banners/banner-2v2-duos.webp',
  'banner-5v5-quintet-deadmans.webp': 'banners/banner-5v5-quintet-deadmans.webp',
  'banner-8v8-boulderfields.webp': 'banners/banner-8v8-boulderfields.webp',
  'map-gobi.webp': 'maps/map-gobi.webp',
  'map-boulderfields.webp': 'maps/map-boulderfields.webp',
  'map-deadmans.webp': 'maps/map-deadmans.webp',
  'ranks/rank-wood.webp': 'ranks/128/rank-wood.webp',
  'ranks/rank-bronze.webp': 'ranks/128/rank-bronze.webp',
  'ranks/rank-silver.webp': 'ranks/128/rank-silver.webp',
  'ranks/rank-gold.webp': 'ranks/128/rank-gold.webp',
  'ranks/rank-demonic.webp': 'ranks/128/rank-demonic.webp',
};
export const MAX_ART_BYTES = 400 * 1024;

function cslBrandAssets(): Plugin {
  const src = join(here, '..', '..', 'assets', 'brand', 'csl');
  const out = join(here, 'public', 'brand');
  return {
    name: 'csl-brand-assets',
    buildStart() {
      if (process.env.VITEST) return; // unit tests never load images
      for (const [name, from] of Object.entries(BRAND_ASSETS)) {
        const file = join(src, from);
        let size: number;
        try {
          size = statSync(file).size;
        } catch {
          throw new Error(`CSL brand art missing: assets/brand/csl/${from}`);
        }
        if (size > MAX_ART_BYTES) {
          throw new Error(`${from} is ${size} bytes; brand art must be <= ${MAX_ART_BYTES}`);
        }
        mkdirSync(dirname(join(out, name)), { recursive: true });
        copyFileSync(file, join(out, name));
      }
    },
  };
}

// https://v2.tauri.app/start/frontend/vite/
export default defineConfig({
  plugins: [react(), cslBrandAssets()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host ?? false,
    ws: host ? { protocol: 'ws', host, port: 1421 } : undefined,
    watch: { ignored: ['**/src-tauri/**'] },
  },
  envPrefix: ['VITE_', 'TAURI_ENV_*'],
  build: {
    // WebView2 on Windows 10 2004+ is evergreen Chromium.
    target: 'chrome120',
    sourcemap: false,
    assetsInlineLimit: 0,
    chunkSizeWarningLimit: 400,
  },
  test: {
    environment: 'jsdom',
    setupFiles: ['./src/test/setup.ts'],
    // Only the token files are read by tests (as ?raw / from disk, for the contrast check).
    css: { include: [/tokens\.css/] },
    restoreMocks: true,
    include: ['src/**/*.test.{ts,tsx}'],
  },
});
