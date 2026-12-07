// `pnpm screenshots` — starts the Vite dev server in FIXTURE mode (mock API adapter, DEV FIXTURES
// badge) and captures every screen at 1440x900 (deviceScaleFactor 1) into docs/screenshots/.
import { spawn } from 'node:child_process';
import { mkdirSync } from 'node:fs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const require = createRequire(import.meta.url);
const { chromium } = require('playwright');

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const outDir = join(root, 'docs', 'screenshots');
mkdirSync(outDir, { recursive: true });
const PORT = 5183;
const BASE = `http://localhost:${PORT}/admin`;

async function waitForServer() {
  for (let i = 0; i < 100; i++) {
    try {
      const r = await fetch(`${BASE}/`);
      if (r.ok) return;
    } catch {
      /* not up yet */
    }
    await new Promise((r) => setTimeout(r, 300));
  }
  throw new Error('dev server did not start');
}

const server = spawn('pnpm', ['exec', 'vite', '--mode', 'fixtures', '--port', String(PORT)], {
  cwd: root,
  stdio: 'ignore',
});
const stop = () => server.kill('SIGTERM');
process.on('exit', stop);

try {
  await waitForServer();
  const browser = await chromium.launch();

  async function session(role) {
    const ctx = await browser.newContext({
      viewport: { width: 1440, height: 900 },
      deviceScaleFactor: 1,
      reducedMotion: 'reduce',
    });
    if (role) {
      await ctx.addInitScript((r) => {
        sessionStorage.setItem('csl.admin.refresh', `fixture-refresh-${r}`);
      }, role);
    }
    const page = await ctx.newPage();
    page.on('pageerror', (e) => console.error('PAGE ERROR', e.message));
    return { ctx, page };
  }

  async function shot(page, name) {
    await page.evaluate(() => document.fonts.ready);
    await page.waitForTimeout(250);
    await page.screenshot({ path: join(outDir, `${name}.png`) });
    console.log('captured', name);
  }

  // --- signed out: sign-in screen (idle + waiting for approval)
  {
    const { ctx, page } = await session(null);
    await page.goto(`${BASE}/`);
    await page.getByRole('button', { name: 'Login with Steam' }).waitFor();
    await shot(page, '01-signin');
    await page.getByRole('button', { name: 'Login with Steam' }).click();
    await page.getByText('WXYZ-1234').waitFor();
    await shot(page, '02-signin-waiting');
    await ctx.close();
  }

  // --- player: access denied
  {
    const { ctx, page } = await session('player');
    await page.goto(`${BASE}/`);
    await page.getByRole('heading', { name: 'Access denied' }).waitFor();
    await shot(page, '03-access-denied');
    await ctx.close();
  }

  // --- admin
  {
    const { ctx, page } = await session('admin');
    await page.goto(`${BASE}/`);
    await page.locator('table.data-table tbody tr').first().waitFor();
    await shot(page, '04-queue-table');

    await page.keyboard.press('j');
    await page.keyboard.press('j');
    await page.keyboard.press('?');
    await page.getByRole('dialog', { name: 'Keyboard shortcuts' }).waitFor();
    await shot(page, '05-shortcut-help');
    await page.keyboard.press('Escape');

    await page.goto(`${BASE}/?view=grid&status=pending&sort=score&min_score=60`);
    await page.locator('ul.grid li').first().waitFor();
    await shot(page, '06-queue-grid-filtered');

    await page.goto(`${BASE}/?kind=team_wipe&min_score=95`);
    await page.getByText('No clips match these filters').waitFor();
    await shot(page, '07-queue-empty');

    await page.goto(`${BASE}/?sort=score&status=pending`);
    await page.locator('table.data-table tbody tr a.clip-link').first().click();
    await page.getByRole('heading', { name: 'Review' }).waitFor();
    await page.waitForTimeout(400);
    await shot(page, '08-clip-detail');

    await page.goto(`${BASE}/collections`);
    await page.locator('table.data-table tbody tr').first().waitFor();
    await shot(page, '09-collections');

    await page.locator('a.clip-link').first().click();
    await page.locator('table.data-table tbody tr').first().waitFor();
    await shot(page, '10-collection-detail');

    await page.goto(`${BASE}/clips/01920c11-0000-7000-8000-000000000001`);
    await page.getByRole('heading', { name: 'Review' }).waitFor();
    await page.waitForTimeout(400);
    await shot(page, '16-clip-deep-link');

    // F-40: a clip whose upload failed the server's SHA-256 check (fixture world.quarantined)
    await page.goto(`${BASE}/clips/01920c11-0000-7000-8000-000000000bad`);
    await page.getByRole('heading', { name: 'Review' }).waitFor();
    await page.locator('.format-banner img').evaluate((img) => img.decode());
    await page.waitForTimeout(400);
    await shot(page, '19-clip-quarantined');

    await page.goto(`${BASE}/?sort=score`);
    await page.locator('table.data-table tbody tr').first().waitFor();
    await page.locator('table.data-table tbody tr').nth(1).hover();
    await page.waitForTimeout(300);
    await shot(page, '17-queue-hover-preview');

    // queue scoped to one match: its format banner (format comes from the clips' match context)
    await page.goto(`${BASE}/?match=01920a7c-0000-7000-8000-000000000001`);
    await page.locator('.format-banner img').waitFor();
    await page.locator('table.data-table tbody tr').first().waitFor();
    await page.waitForTimeout(300);
    await shot(page, '18-queue-match-banner');

    await page.goto(`${BASE}/storage`);
    await page.getByRole('heading', { name: 'Uploaded per day' }).waitFor();
    await shot(page, '11-storage');

    await page.goto(`${BASE}/users`);
    await page.locator('table.data-table tbody tr').first().waitFor();
    await shot(page, '12-users');

    await page.goto(`${BASE}/servers`);
    await page.locator('table.data-table tbody tr').first().waitFor();
    await shot(page, '13-servers');

    await page.getByRole('button', { name: 'Register server' }).first().click();
    await page.getByLabel('Server name').fill('CSL EU-2');
    await page.getByRole('button', { name: 'Register', exact: true }).click();
    await page.getByText('This secret is shown only once.').waitFor();
    await shot(page, '14-server-secret');

    await page.goto(`${BASE}/tournaments`);
    await page.locator('table.data-table tbody tr').first().waitFor();
    await shot(page, '15-tournaments');
    await ctx.close();
  }

  await browser.close();
} finally {
  stop();
}
