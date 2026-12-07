// Accessibility smoke check: runs axe-core (WCAG 2.1 A/AA rules) on the main screens in browser
// fixture mode and fails on any serious or critical violation.
//
//   pnpm a11y
//
// Uses the preinstalled Playwright (resolved through NODE_PATH); never downloads browsers.
/* global window */
import { createRequire } from 'node:module';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer } from 'vite';

const require = createRequire(import.meta.url);
const { chromium } = require('playwright');

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const axeSource = await readFile(require.resolve('axe-core/axe.min.js'), 'utf8');

const PAGES = [
  { name: 'home', hash: '/' },
  { name: 'home-empty', scenario: 'empty', hash: '/' },
  { name: 'clips', hash: '/clips' },
  { name: 'clip-viewer-map', hash: '/clips/0193a5f0-0000-7005-8000-000000000008' },
  { name: 'tournament-live', hash: '/tournament' },
  { name: 'tournament-login', scenario: 'signed_out', hash: '/tournament' },
  { name: 'uploads', hash: '/uploads' },
  // F-41: rejected upload note (danger tone) and the disabled Retry.
  { name: 'clip-viewer-quarantined', hash: '/clips/0193a5f0-0000-7005-8000-00000000000c' },
  { name: 'settings-about', hash: '/settings/about' },
  // SEC-301: whole-PC game audio warning (Home hero) and the fallback toggle + info notice.
  { name: 'home-whole-pc', query: { game_audio: 'system_loopback' }, hash: '/' },
  { name: 'settings-audio', query: { game_audio: 'unavailable' }, hash: '/settings/audio' },
  { name: 'first-run', query: { first_run: '1' }, hash: '/' },
  // P-H6: memory estimate and the 1440p144 / 4K60 sizing guide table.
  { name: 'settings-replay', hash: '/settings/replay' },
  // F-81: recorder restarting after a crash, with the "Open crash folder" link.
  { name: 'home-crashed', scenario: 'crashed', hash: '/' },
  // SEC-315: the account confirmation for an upload queued before accounts were tracked.
  {
    name: 'uploads-adopt',
    query: { legacy_upload: '1' },
    hash: '/uploads',
    open: { button: 'Resume upload', dialog: 'Confirm the account' },
  },
];

const server = await createServer({
  root,
  logLevel: 'error',
  server: { port: 4418, strictPort: false, host: '127.0.0.1' },
});
await server.listen();
const base = server.resolvedUrls?.local[0] ?? 'http://127.0.0.1:4418/';
const browser = await chromium.launch();
let failures = 0;
try {
  for (const p of PAGES) {
    const context = await browser.newContext({
      viewport: { width: 1440, height: 900 },
      reducedMotion: 'reduce',
      colorScheme: 'dark',
    });
    const page = await context.newPage();
    const params = new URLSearchParams(p.query ?? {});
    if (p.scenario) params.set('scenario', p.scenario);
    const qs = params.size ? `?${params}` : '';
    await page.goto(`${base}${qs}#${p.hash}`, { waitUntil: 'networkidle' });
    await page.locator('.app').waitFor();
    if (p.open) {
      await page.getByRole('button', { name: p.open.button, exact: true }).first().click();
      await page.getByRole('dialog', { name: p.open.dialog }).waitFor();
    }
    await page.waitForTimeout(500);
    await page.addScriptTag({ content: axeSource });
    const result = await page.evaluate(() =>
      window.axe.run(window.document, {
        runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'] },
      }),
    );
    const bad = result.violations.filter((v) => v.impact === 'serious' || v.impact === 'critical');
    const minor = result.violations.length - bad.length;
    console.log(
      `${p.name.padEnd(18)} ${result.passes.length} rules passed, ${bad.length} serious/critical, ${minor} minor`,
    );
    for (const v of result.violations) {
      console.log(`  [${v.impact}] ${v.id}: ${v.help}`);
      for (const n of v.nodes.slice(0, 5)) console.log(`    ${n.target.join(' ')}`);
    }
    failures += bad.length;
    await context.close();
  }
} finally {
  await browser.close();
  await server.close();
}
if (failures > 0) {
  console.error(`\n${failures} serious/critical accessibility violation(s).`);
  process.exitCode = 1;
} else {
  console.log('\nOK: no serious or critical axe violations.');
}
