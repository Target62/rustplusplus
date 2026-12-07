// `pnpm a11y` — runs axe-core (WCAG 2.1 A/AA incl. colour contrast) against every screen in
// fixture mode. Exits non-zero on any violation.
import { spawn } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const require = createRequire(import.meta.url);
const { chromium } = require('playwright');
const axeSource = readFileSync(require.resolve('axe-core/axe.min.js'), 'utf8');

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const PORT = 5184;
const BASE = `http://localhost:${PORT}/admin`;

const server = spawn('pnpm', ['exec', 'vite', '--mode', 'fixtures', '--port', String(PORT)], {
  cwd: root,
  stdio: 'ignore',
});
const stop = () => server.kill('SIGTERM');
process.on('exit', stop);

async function waitForServer() {
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`${BASE}/`)).ok) return;
    } catch {
      /* not up yet */
    }
    await new Promise((r) => setTimeout(r, 300));
  }
  throw new Error('dev server did not start');
}

const SCREENS = [
  ['signin', null, '/', 'button:has-text("Login with Steam")'],
  ['denied', 'player', '/', 'h1:has-text("Access denied")'],
  ['queue-table', 'admin', '/', 'table.data-table tbody tr'],
  ['queue-grid', 'admin', '/?view=grid', 'ul.grid li'],
  ['queue-empty', 'admin', '/?min_score=99&kind=team_wipe', 'text=No clips match these filters'],
  [
    'queue-match-banner',
    'admin',
    '/?match=01920a7c-0000-7000-8000-000000000001',
    '.format-banner img',
  ],
  ['collections', 'admin', '/collections', 'table.data-table tbody tr'],
  [
    'collection-detail',
    'admin',
    '/collections/0192c011-0000-7000-8000-000000000001',
    'button:has-text("Rename")',
  ],
  [
    'clip-deep-link',
    'admin',
    '/clips/01920c11-0000-7000-8000-000000000001',
    'h2:has-text("Review")',
  ],
  [
    'clip-quarantined',
    'admin',
    '/clips/01920c11-0000-7000-8000-000000000bad',
    'h2:has-text("Review")',
  ],
  ['storage', 'admin', '/storage', 'h2:has-text("Uploaded per day")'],
  ['users', 'admin', '/users', 'table.data-table tbody tr'],
  ['servers', 'admin', '/servers', 'table.data-table tbody tr'],
  ['monitoring', 'admin', '/monitoring', 'table.data-table tbody tr'],
  ['telemetry', 'admin', '/telemetry', 'table.data-table tbody tr'],
  ['tournaments', 'admin', '/tournaments', 'table.data-table tbody tr'],
];

let failed = false;
try {
  await waitForServer();
  const browser = await chromium.launch();
  for (const [name, role, path, ready] of SCREENS) {
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    if (role) {
      await ctx.addInitScript(
        (r) => sessionStorage.setItem('csl.admin.refresh', `fixture-refresh-${r}`),
        role,
      );
    }
    const page = await ctx.newPage();
    await page.goto(`${BASE}${path}`);
    await page.locator(ready).first().waitFor();
    await page.evaluate(() => document.fonts.ready);
    await page.evaluate(axeSource);
    const result = await page.evaluate(() =>
      // eslint-disable-next-line no-undef
      axe.run(document, { runOnly: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'] }),
    );
    for (const v of result.violations) {
      failed = true;
      console.error(`[${name}] ${v.id} (${v.impact}): ${v.help}`);
      for (const n of v.nodes.slice(0, 3))
        console.error(`    ${n.target.join(' ')}  ${n.failureSummary?.split('\n')[1] ?? ''}`);
    }
    console.log(
      `${name}: ${result.violations.length} violations, ${result.passes.length} rules passed`,
    );
    await ctx.close();
  }
  await browser.close();
} finally {
  stop();
}
process.exit(failed ? 1 : 0);
