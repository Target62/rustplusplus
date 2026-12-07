import {
  lstatSync,
  mkdirSync,
  readFileSync,
  realpathSync,
  unlinkSync,
  writeFileSync,
} from 'node:fs';
import { dirname, isAbsolute, join, sep } from 'node:path';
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
 *
 * SEC-215: a source must be a regular file (not a symlink), resolve inside assets/brand/csl and
 * start with the RIFF....WEBP magic; otherwise the build fails. The checked bytes are the bytes
 * written, so nothing can change between the check and the copy.
 *
 * SEC-310: the destination is never written through a symlink, junction or hard link
 * (`writeBrandArt`).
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

/** Folder the art is copied to, relative to the app folder (git-ignored). */
export const BRAND_OUT_DIR = 'public/brand';

function errorCode(err: unknown): string | undefined {
  return typeof err === 'object' && err !== null && 'code' in err ? String(err.code) : undefined;
}

/**
 * SEC-310: write one copied file at `base/rel` without ever writing through a link.
 *
 * * Every folder from `base` down to the file must be a real directory: a symlink (or, on
 *   Windows, a junction, which Node reports as a symlink) fails the build instead of being
 *   followed. Missing folders are created one level at a time.
 * * The destination is `lstat`ed, never `stat`ed: an existing symlink is removed (the link, not
 *   its target), and so is an existing regular file (it may be a hard link to a file elsewhere,
 *   which writing in place would change). Anything else (a folder, a FIFO, a socket) fails the
 *   build.
 * * The file is then created exclusively (`wx`, `O_CREAT | O_EXCL`), which never follows a link
 *   and fails if anything reappeared at the path in between.
 */
export function writeBrandArt(base: string, rel: string, bytes: Uint8Array): void {
  const parts = rel.split(/[\\/]/);
  if (isAbsolute(rel) || parts.some((p) => p === '' || p === '.' || p === '..')) {
    throw new Error(`${rel}: brand art destination must be a plain relative path`);
  }
  let dir = base;
  for (const part of parts.slice(0, -1)) {
    dir = join(dir, part);
    let info;
    try {
      info = lstatSync(dir);
    } catch (err) {
      if (errorCode(err) !== 'ENOENT') throw err;
      mkdirSync(dir);
      info = lstatSync(dir);
    }
    if (info.isSymbolicLink() || !info.isDirectory()) {
      throw new Error(`${rel}: ${dir} must be a real folder, not a link`);
    }
  }
  const dest = join(base, ...parts);
  let existing;
  try {
    existing = lstatSync(dest);
  } catch (err) {
    if (errorCode(err) !== 'ENOENT') throw err;
  }
  if (existing) {
    if (!existing.isSymbolicLink() && !existing.isFile()) {
      throw new Error(`${rel}: the destination exists and is not a regular file`);
    }
    unlinkSync(dest);
  }
  writeFileSync(dest, bytes, { flag: 'wx' });
}

function cslBrandAssets(): Plugin {
  return {
    name: 'csl-brand-assets',
    buildStart() {
      if (process.env.VITEST) return; // unit tests never load images
      for (const [name, from] of Object.entries(BRAND_ASSETS)) {
        // SEC-215 checks on the source, SEC-310 on the destination (lstat, unlink, then `wx`).
        writeBrandArt(here, `${BRAND_OUT_DIR}/${name}`, readBrandArt(from));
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
