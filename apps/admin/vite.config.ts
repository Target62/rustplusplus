/// <reference types="vitest/config" />
import { copyFileSync, mkdirSync, statSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';

const here = dirname(fileURLToPath(import.meta.url));

/**
 * CSL brand art (owned by CSL, see assets/brand/csl/README.md). The single source of truth is the
 * repository's `assets/brand/csl/`; this step copies the files the console uses into
 * `public/brand/` (git-ignored) on every dev-server start and build, so nothing is duplicated in
 * git. Served as `/admin/brand/<name>`. Each file must stay <= 400 KB (brief §8).
 */
export const BRAND_ASSETS: Record<string, string> = {
  'league-background.webp': 'backgrounds/league-background.webp',
  'csl-operator.webp': 'characters/csl-operator.webp',
  'banner-1v1-solos.webp': 'banners/banner-1v1-solos.webp',
  'banner-2v2-duos.webp': 'banners/banner-2v2-duos.webp',
  'banner-5v5-quintet-deadmans.webp': 'banners/banner-5v5-quintet-deadmans.webp',
  'banner-8v8-boulderfields.webp': 'banners/banner-8v8-boulderfields.webp',
  'ranks/rank-wood.webp': 'ranks/128/rank-wood.webp',
  'ranks/rank-bronze.webp': 'ranks/128/rank-bronze.webp',
  'ranks/rank-silver.webp': 'ranks/128/rank-silver.webp',
  'ranks/rank-gold.webp': 'ranks/128/rank-gold.webp',
  'ranks/rank-demonic.webp': 'ranks/128/rank-demonic.webp',
};
const MAX_ART_BYTES = 400 * 1024;

function cslBrandAssets(): Plugin {
  const src = join(here, '..', '..', 'assets', 'brand', 'csl');
  const out = join(here, 'public', 'brand');
  return {
    name: 'csl-brand-assets',
    buildStart() {
      if (process.env.VITEST) return; // unit tests never load images
      for (const [name, from] of Object.entries(BRAND_ASSETS)) {
        const file = join(src, from);
        const size = statSync(file).size; // throws (fails the build) when the art is missing
        if (size > MAX_ART_BYTES) {
          throw new Error(`${from} is ${size} bytes; brand art must be <= ${MAX_ART_BYTES}`);
        }
        mkdirSync(dirname(join(out, name)), { recursive: true });
        copyFileSync(file, join(out, name));
      }
    },
  };
}

/**
 * Production-only strict CSP (meta tag). Dev/fixture modes skip it because Vite's dev server
 * injects inline scripts for HMR. `frame-ancestors` cannot be set via meta; the backend sends
 * `X-Frame-Options: DENY` (see docs/agents/AGENT-09-admin.md for the recommended header CSP).
 */
function cspPlugin(apiOrigin: string): Plugin {
  const connect = ["'self'", apiOrigin].filter(Boolean).join(' ');
  const csp = [
    "default-src 'none'",
    "script-src 'self'",
    "style-src 'self'",
    "style-src-attr 'unsafe-inline'",
    "img-src 'self' data: https:", // Steam avatar CDN
    "font-src 'self'",
    `connect-src ${connect}`,
    // Presigned R2 URLs live on a bucket/account host that is deployment specific.
    "media-src 'self' https: blob:",
    "base-uri 'none'",
    "form-action 'none'",
    "object-src 'none'",
  ].join('; ');
  return {
    name: 'csl-csp',
    apply: 'build',
    transformIndexHtml(html) {
      return html.replace(
        '<!--CSP-->',
        `<meta http-equiv="Content-Security-Policy" content="${csp}" />`,
      );
    },
  };
}

export default defineConfig(({ mode }) => {
  const apiOrigin = process.env.VITE_API_BASE_URL
    ? new URL(process.env.VITE_API_BASE_URL).origin
    : '';
  return {
    base: '/admin/',
    plugins: [react(), cspPlugin(apiOrigin), cslBrandAssets()],
    define: {
      // Statically replaced: the fixture adapter is dead-code-eliminated from production builds.
      __FIXTURES__: JSON.stringify(mode === 'fixtures'),
    },
    build: { sourcemap: false, target: 'es2022' },
    server: { port: 5183, strictPort: true },
    test: {
      environment: 'jsdom',
      setupFiles: ['./vitest.setup.ts'],
      css: false,
      restoreMocks: true,
    },
  };
});
