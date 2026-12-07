// Visual self-review: runs the Vite dev server in browser fixture mode and captures every
// screen at 1440×900 (deviceScaleFactor 1) into docs/screenshots/.
//
//   pnpm screenshots            # all shots
//   pnpm screenshots home clips # only shots whose name contains one of the filters
//
// Uses the preinstalled Playwright (resolved through NODE_PATH); never downloads browsers.
/* global document */
import { createRequire } from 'node:module';
import { mkdir } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer } from 'vite';

const require = createRequire(import.meta.url);
const { chromium } = require('playwright');

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const outDir = path.join(root, 'docs/screenshots');
const FIRST_CLIP = '0193a5f0-0000-7005-8000-000000000001';
/** 8v8 match on Boulderfields (F-19 map we have art for). */
const MAP_CLIP = '0193a5f0-0000-7005-8000-000000000008';
/** 2v2 match on a map without CSL art: format banner, map named as text. */
const UNKNOWN_MAP_CLIP = '0193a5f0-0000-7005-8000-00000000000d';
/** Uploaded, then quarantined by the server (F-41): rejected, never retried. */
const QUARANTINED_CLIP = '0193a5f0-0000-7005-8000-00000000000c';

/** @type {{name: string, scenario?: string, query?: Record<string, string>, hash: string, act?: (page: import('playwright').Page) => Promise<void>}[]} */
const SHOTS = [
  { name: '01-home-live', hash: '/' },
  // SEC-301: game audio recorded from the whole PC (opt-in fallback in use).
  { name: '01b-home-whole-pc', query: { game_audio: 'system_loopback' }, hash: '/' },
  { name: '02-home-disconnected', scenario: 'disconnected', hash: '/' },
  { name: '03-clips', hash: '/clips' },
  {
    name: '04-clips-selection',
    hash: '/clips',
    act: async (page) => {
      const boxes = page.locator('.clip-card__check input');
      await boxes.nth(0).check({ force: true });
      await boxes.nth(2).check({ force: true });
      await boxes.nth(5).check({ force: true });
      await page.locator('.clip-card').nth(6).hover();
    },
  },
  {
    name: '05-clips-filtered',
    hash: '/clips',
    act: async (page) => {
      await page.getByRole('button', { name: 'Match clips' }).click();
      await page.getByLabel('Minimum score').selectOption('75');
      await page.getByLabel('Sort clips').selectOption('score');
    },
  },
  { name: '06-clips-empty', scenario: 'empty', hash: '/clips' },
  { name: '07-clip-viewer', hash: `/clips/${FIRST_CLIP}` },
  { name: '08-tournament-live', hash: '/tournament' },
  { name: '09-tournament-login', scenario: 'signed_out', hash: '/tournament' },
  {
    name: '09b-tournament-login-dialog',
    scenario: 'signed_out',
    hash: '/tournament',
    act: async (page) => {
      await page.getByRole('button', { name: 'Login with Steam' }).click();
      await page.getByRole('dialog').waitFor();
    },
  },
  {
    name: '10-tournament-disconnected',
    scenario: 'disconnected',
    hash: '/tournament',
    act: async (page) => {
      await page.getByRole('button', { name: 'Login with Steam' }).click();
      await page.getByText('Login service not connected').waitFor();
    },
  },
  { name: '11-uploads', hash: '/uploads' },
  { name: '12-settings-video', hash: '/settings/video' },
  { name: '13-settings-audio', hash: '/settings/audio' },
  {
    name: '13b-settings-audio-unavailable',
    query: { game_audio: 'unavailable' },
    hash: '/settings/audio',
  },
  { name: '14-settings-audio-disconnected', scenario: 'disconnected', hash: '/settings/audio' },
  { name: '15-settings-replay', hash: '/settings/replay' },
  { name: '16-settings-clips', hash: '/settings/clips' },
  {
    name: '17-settings-validation',
    hash: '/settings/video',
    act: async (page) => {
      const fps = page.getByLabel('Frame rate', { exact: true });
      await fps.fill('500');
      await page.getByLabel('Keyframe interval').fill('50');
    },
  },
  { name: '18-settings-uploads', hash: '/settings/uploads' },
  { name: '19-settings-hotkeys', hash: '/settings/hotkeys' },
  { name: '20-settings-about', hash: '/settings/about' },
  {
    name: '21-toast-clip-saved',
    hash: '/',
    act: async (page) => {
      await page
        .getByRole('button', { name: /Save last 30 s/ })
        .first()
        .click();
      await page.locator('.toast--clip').waitFor();
      await page.waitForTimeout(1200);
    },
  },
  {
    name: '22-delete-dialog',
    hash: `/clips/${FIRST_CLIP}`,
    act: async (page) => {
      await page.getByRole('button', { name: 'Delete clip' }).click();
      await page.getByRole('dialog').waitFor();
    },
  },
  {
    name: '23-first-run-privacy',
    query: { first_run: '1' },
    hash: '/',
    act: async (page) => {
      await page.getByRole('dialog').waitFor();
    },
  },
  { name: '24-home-recorder-crashed', scenario: 'crashed', hash: '/' },
  { name: '25-settings-account', hash: '/settings/account' },
  {
    name: '26-delete-account-dialog',
    hash: '/settings/account',
    act: async (page) => {
      await page.getByRole('button', { name: 'Delete account' }).click();
      await page.getByRole('dialog').waitFor();
    },
  },
  { name: '27-clip-viewer-map-art', hash: `/clips/${MAP_CLIP}` },
  { name: '28-clip-viewer-unknown-map', hash: `/clips/${UNKNOWN_MAP_CLIP}` },
  { name: '29-home-empty', scenario: 'empty', hash: '/' },
  { name: '30-clip-viewer-quarantined', hash: `/clips/${QUARANTINED_CLIP}` },
  {
    name: '31-uploads-rejected',
    hash: '/uploads',
    act: async (page) => {
      const rejected = page.getByRole('region', { name: 'Rejected by CSL Capture cloud' });
      await rejected.scrollIntoViewIfNeeded();
      await rejected.locator('details').first().locator('summary').click();
    },
  },
];

async function settle(page) {
  await page.evaluate(() => document.fonts.ready);
  // Wait (bounded) for visible thumbnails generated from the dev fixture video.
  await page
    .waitForFunction(
      () => {
        const thumbs = [...document.querySelectorAll('[data-thumb-ready]')];
        return (
          thumbs.length === 0 || thumbs.every((t) => t.getAttribute('data-thumb-ready') === 'true')
        );
      },
      undefined,
      { timeout: 15_000 },
    )
    .catch(() => console.warn('  thumbnails not all ready'));
  // Brand art is lazy-loaded; wait (bounded) until every image on screen has decoded.
  await page
    .waitForFunction(() => [...document.images].every((i) => i.complete), undefined, {
      timeout: 10_000,
    })
    .catch(() => console.warn('  images not all loaded'));
  await page.waitForTimeout(400);
}

async function main() {
  const filters = process.argv.slice(2);
  const shots = filters.length
    ? SHOTS.filter((s) => filters.some((f) => s.name.includes(f)))
    : SHOTS;
  await mkdir(outDir, { recursive: true });

  const server = await createServer({
    root,
    logLevel: 'error',
    server: { port: 4417, strictPort: false, host: '127.0.0.1' },
  });
  await server.listen();
  const base = server.resolvedUrls?.local[0] ?? 'http://127.0.0.1:4417/';
  const browser = await chromium.launch();
  const errors = [];
  try {
    for (const shot of shots) {
      const context = await browser.newContext({
        viewport: { width: 1440, height: 900 },
        deviceScaleFactor: 1,
        reducedMotion: 'reduce',
        colorScheme: 'dark',
      });
      const page = await context.newPage();
      page.on('pageerror', (e) => errors.push(`${shot.name}: ${e.message}`));
      page.on('console', (m) => {
        if (m.type() === 'error') errors.push(`${shot.name}: ${m.text()}`);
      });
      const params = new URLSearchParams(shot.query ?? {});
      if (shot.scenario) params.set('scenario', shot.scenario);
      const qs = params.size ? `?${params}` : '';
      await page.goto(`${base}${qs}#${shot.hash}`, { waitUntil: 'networkidle' });
      await page.locator('.app').waitFor();
      await settle(page);
      if (shot.act) {
        await shot.act(page);
        await settle(page);
      }
      const file = path.join(outDir, `${shot.name}.png`);
      await page.screenshot({ path: file });
      console.log('captured', path.relative(root, file));
      await context.close();
    }
  } finally {
    await browser.close();
    await server.close();
  }
  if (errors.length) {
    console.error('Browser errors:\n' + errors.join('\n'));
    process.exitCode = 1;
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
