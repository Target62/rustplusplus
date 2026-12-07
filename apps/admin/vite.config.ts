/// <reference types="vitest/config" />
import { lstatSync, mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';

const here = dirname(fileURLToPath(import.meta.url));

/**
 * CSL brand art (owned by CSL, see assets/brand/csl/README.md). The single source of truth is the
 * repository's `assets/brand/csl/`; this step copies the files the console uses into
 * `public/brand/` (git-ignored) on every dev-server start and build, so nothing is duplicated in
 * git. Served as `/admin/brand/<name>`. Each file must stay <= 400 KB (brief §8).
 *
 * SEC-215: a source must be a regular file (not a symlink), resolve inside assets/brand/csl and
 * start with the RIFF....WEBP magic; otherwise the build fails. The checked bytes are the bytes
 * written, so nothing can change between the check and the copy.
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
export const MAX_ART_BYTES = 400 * 1024;
export const BRAND_SOURCE_DIR = join(here, '..', '..', 'assets', 'brand', 'csl');

/** `RIFF <size> WEBP`. */
export function isWebp(bytes: Uint8Array): boolean {
  const ascii = (at: number, text: string) =>
    Array.from({ length: text.length }, (_, i) => bytes[at + i]).every(
      (b, i) => b === text.charCodeAt(i),
    );
  return bytes.length >= 12 && ascii(0, 'RIFF') && ascii(8, 'WEBP');
}

/** Read one brand source after the SEC-215 checks; throws with a build-friendly message. */
export function readBrandArt(from: string, srcDir = BRAND_SOURCE_DIR): Buffer {
  const file = join(srcDir, from);
  let link;
  try {
    link = lstatSync(file);
  } catch {
    throw new Error(`CSL brand art missing: assets/brand/csl/${from}`);
  }
  if (link.isSymbolicLink() || !link.isFile()) {
    throw new Error(`${from}: brand art must be a regular file, not a symlink`);
  }
  // A symlinked parent directory would still lead outside the art folder.
  const root = realpathSync(srcDir);
  if (!realpathSync(file).startsWith(root + sep)) {
    throw new Error(`${from}: brand art must stay inside assets/brand/csl`);
  }
  if (link.size > MAX_ART_BYTES) {
    throw new Error(`${from} is ${link.size} bytes; brand art must be <= ${MAX_ART_BYTES}`);
  }
  const bytes = readFileSync(file);
  if (bytes.length > MAX_ART_BYTES) {
    throw new Error(`${from} is ${bytes.length} bytes; brand art must be <= ${MAX_ART_BYTES}`);
  }
  if (!isWebp(bytes)) throw new Error(`${from}: not a WebP image`);
  return bytes;
}

/**
 * SEC-310: write `bytes` to `dest` without following a link already there. Anything that is not a
 * regular file (symlink, directory, ...) is removed first; `wx` then refuses to follow a link
 * created in the meantime.
 */
export function writeBrandArt(dest: string, bytes: Uint8Array): void {
  let existing;
  try {
    existing = lstatSync(dest);
  } catch {
    existing = undefined; // nothing there yet
  }
  if (existing) rmSync(dest, { recursive: true, force: true });
  writeFileSync(dest, bytes, { flag: 'wx' });
}

function cslBrandAssets(): Plugin {
  const out = join(here, 'public', 'brand');
  return {
    name: 'csl-brand-assets',
    buildStart() {
      if (process.env.VITEST) return; // unit tests never load images
      for (const [name, from] of Object.entries(BRAND_ASSETS)) {
        const bytes = readBrandArt(from); // throws (fails the build) on any violation
        mkdirSync(dirname(join(out, name)), { recursive: true });
        writeBrandArt(join(out, name), bytes);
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
