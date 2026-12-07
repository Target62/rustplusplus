// Desktop UI benchmarks in headless Chromium (Playwright preinstalled; no browser download).
//
//   node tools/perf/ui_bench.mjs bundle                 production bundle size (raw / gzip) from apps/desktop/dist
//   node tools/perf/ui_bench.mjs coldstart [runs=15]    cold-start JS parse/compile/eval of the production bundle
//   node tools/perf/ui_bench.mjs idle [reps=4] [secs=20] idle CPU, animations running vs paused (motion.ts)
//
// THIS IS NOT WebView2. It is headless Chromium (software GL) on a shared Linux container: a
// proxy for relative comparisons (running vs paused, before vs after a change), never a
// Windows or GPU number. See docs/perf/windows-benchmark-plan.md for the WebView2 procedure (F-36).
import { createRequire } from 'node:module';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import zlib from 'node:zlib';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const desktop = path.resolve(here, '../../apps/desktop');
const require = createRequire(path.join(desktop, 'package.json'));
const dist = path.join(desktop, 'dist');
const cmd = process.argv[2];

function pct(sorted, p) {
  const rank = Math.ceil(p * sorted.length);
  return sorted[Math.min(Math.max(rank, 1), sorted.length) - 1];
}
function dist_(samples) {
  const s = [...samples].sort((a, b) => a - b);
  const mean = s.reduce((a, b) => a + b, 0) / s.length;
  return `n=${s.length} min=${s[0].toFixed(1)} p50=${pct(s, 0.5).toFixed(1)} p95=${pct(s, 0.95).toFixed(1)} max=${s[s.length - 1].toFixed(1)} mean=${mean.toFixed(1)}`;
}
function banner() {
  const c = os.cpus();
  console.log(
    `# host: ${c[0].model}, ${c.length} vCPU, ${(os.totalmem() / 2 ** 30).toFixed(1)} GiB RAM, loadavg ${os.loadavg().map((x) => x.toFixed(2)).join(' ')}`,
  );
}
function walk(dir) {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = path.join(dir, e.name);
    return e.isDirectory() ? walk(p) : [p];
  });
}

function bundle() {
  const rows = walk(dist).map((p) => {
    const b = fs.readFileSync(p);
    return {
      file: path.relative(dist, p),
      raw: b.length,
      gzip: zlib.gzipSync(b, { level: 9 }).length,
      brotli: zlib.brotliCompressSync(b).length,
    };
  });
  const sum = (f) => rows.filter(f).reduce((a, r) => ({ raw: a.raw + r.raw, gzip: a.gzip + r.gzip, brotli: a.brotli + r.brotli }), { raw: 0, gzip: 0, brotli: 0 });
  const kib = (n) => (n / 1024).toFixed(1);
  console.log('file,raw_KiB,gzip9_KiB,brotli_KiB');
  for (const r of rows.sort((a, b) => b.raw - a.raw).slice(0, 12)) console.log(`${r.file},${kib(r.raw)},${kib(r.gzip)},${kib(r.brotli)}`);
  for (const [label, f] of [
    ['JS', (r) => r.file.endsWith('.js')],
    ['CSS', (r) => r.file.endsWith('.css')],
    ['fonts (woff2)', (r) => r.file.endsWith('.woff2')],
    ['brand art (lazy)', (r) => r.file.startsWith('brand')],
    ['everything', () => true],
  ]) {
    const s = sum(f);
    console.log(`TOTAL ${label}: raw ${kib(s.raw)} KiB, gzip-9 ${kib(s.gzip)} KiB, brotli ${kib(s.brotli)} KiB`);
  }
}

function serveDist() {
  const types = { '.js': 'text/javascript', '.css': 'text/css', '.html': 'text/html', '.svg': 'image/svg+xml', '.woff2': 'font/woff2', '.webp': 'image/webp' };
  const srv = http.createServer((req, res) => {
    let p = decodeURIComponent(new URL(req.url, 'http://x').pathname);
    if (p === '/') p = '/index.html';
    const f = path.join(dist, p);
    if (!f.startsWith(dist) || !fs.existsSync(f)) {
      res.writeHead(404).end();
      return;
    }
    res.writeHead(200, { 'content-type': types[path.extname(f)] ?? 'application/octet-stream', 'cache-control': 'no-store' });
    fs.createReadStream(f).pipe(res);
  });
  return new Promise((r) => srv.listen(0, '127.0.0.1', () => r(srv)));
}

async function coldstart(runs) {
  const { chromium } = require('playwright');
  const srv = await serveDist();
  const url = `http://127.0.0.1:${srv.address().port}/`;
  const browser = await chromium.launch();
  const m = { dcl: [], load: [], fcp: [], compile: [], evalScript: [], scriptDur: [], taskDur: [], fnParse: [] };
  let rendered = null;
  let consoleErrors = 0;
  for (let i = 0; i < runs + 1; i++) {
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    const page = await ctx.newPage();
    page.on('console', (msg) => msg.type() === 'error' && consoleErrors++);
    const cdp = await ctx.newCDPSession(page);
    await cdp.send('Network.enable');
    await cdp.send('Network.setCacheDisabled', { cacheDisabled: true });
    await browser.startTracing(page, { categories: ['devtools.timeline', 'v8', 'disabled-by-default-v8.compile'] });
    await page.goto(url, { waitUntil: 'load' });
    await page.waitForTimeout(800);
    const nav = await page.evaluate(() => {
      const n = performance.getEntriesByType('navigation')[0];
      const fcp = performance.getEntriesByName('first-contentful-paint')[0];
      return { dcl: n.domContentLoadedEventEnd, load: n.loadEventEnd, fcp: fcp ? fcp.startTime : NaN, app: !!document.querySelector('.app'), text: document.body.innerText.slice(0, 80) };
    });
    const metrics = Object.fromEntries((await cdp.send('Performance.getMetrics').catch(() => ({ metrics: [] }))).metrics.map((x) => [x.name, x.value]));
    await cdp.send('Performance.enable').catch(() => {});
    const trace = JSON.parse((await browser.stopTracing()).toString());
    const ev = trace.traceEvents ?? trace;
    const main = ev.filter((e) => e.ph === 'X' && e.dur !== undefined);
    // main-thread compile (v8.compile) and script evaluation, in ms
    const compile = main.filter((e) => e.name === 'v8.compile').reduce((a, e) => a + e.dur, 0) / 1000;
    const evalS = main.filter((e) => e.name === 'EvaluateScript').reduce((a, e) => a + e.dur, 0) / 1000;
    // Pure parse+compile of the bundle text on the main thread, defeating the code cache:
    const fnParse = await page.evaluate(async () => {
      const src = await (await fetch(document.querySelector('script[type=module]').src)).text();
      // ES module syntax cannot go through `new Function`; wrap by stripping the import/export lines is
      // not faithful, so parse as a module via a Blob URL import is impossible without executing it.
      // Use a classic-script parse of the same text with `export`/`import` statements removed from the tail.
      const body = src.replace(/^import[^;]*;/gm, '').replace(/export\s*\{[^}]*\};?/g, '');
      const t = performance.now();
      try {
        new Function(body + `\n//${Math.random()}`);
      } catch {
        return NaN;
      }
      return performance.now() - t;
    });
    if (i > 0) {
      // run 0 is a warm-up (OS file cache, browser start)
      m.dcl.push(nav.dcl);
      m.load.push(nav.load);
      if (!Number.isNaN(nav.fcp)) m.fcp.push(nav.fcp);
      m.compile.push(compile);
      m.evalScript.push(evalS);
      if (!Number.isNaN(fnParse)) m.fnParse.push(fnParse);
      if (metrics.ScriptDuration !== undefined) m.scriptDur.push(metrics.ScriptDuration * 1000);
    }
    rendered = nav;
    await ctx.close();
  }
  await browser.close();
  srv.close();
  console.log(`# production bundle (apps/desktop/dist) served by a local static server, cache disabled, new context per run, ${runs} measured runs (+1 warm-up), viewport 1440x900`);
  console.log(`# page state after load: .app present=${rendered.app}; body text starts: ${JSON.stringify(rendered.text)}; console errors total=${consoleErrors}`);
  console.log(`DOMContentLoaded (ms):          ${dist_(m.dcl)}`);
  console.log(`load event (ms):                ${dist_(m.load)}`);
  if (m.fcp.length) console.log(`first-contentful-paint (ms):    ${dist_(m.fcp)}`);
  // Trace events are only reported when the headless build emits them (this one did not: all zero).
  if (Math.max(...m.compile) > 0) console.log(`v8.compile main thread (ms):    ${dist_(m.compile)}`);
  if (Math.max(...m.evalScript) > 0) console.log(`EvaluateScript (ms, includes compile of the called code): ${dist_(m.evalScript)}`);
  if (m.fnParse.length) console.log(`new Function parse of JS text (ms, modules stripped, no code cache): ${dist_(m.fnParse)}`);
}

async function idle(reps, secs) {
  const { chromium } = require('playwright');
  const { createServer } = require('vite');
  const server = await createServer({ root: desktop, logLevel: 'error', server: { port: 4431, strictPort: false, host: '127.0.0.1' } });
  await server.listen();
  const base = server.resolvedUrls?.local[0] ?? 'http://127.0.0.1:4431/';
  const browser = await chromium.launch();
  const bcdp = await browser.newBrowserCDPSession();
  const cpu = async () => {
    const info = await bcdp.send('SystemInfo.getProcessInfo');
    const by = {};
    for (const p of info.processInfo) by[p.type] = (by[p.type] ?? 0) + p.cpuTime;
    return by;
  };
  const routes = [
    ['home', '/'],
    ['tournament-live', '/tournament'],
  ];
  const conds = [
    ['animations running', async () => {}, {}],
    ['motion paused (data-motion=paused)', async (page) => page.evaluate(() => (document.documentElement.dataset.motion = 'paused')), {}],
    ['prefers-reduced-motion', async () => {}, { reducedMotion: 'reduce' }],
  ];
  for (const [rname, hash] of routes) {
    const res = Object.fromEntries(conds.map(([n]) => [n, { total: [], renderer: [], gpu: [], browser: [], anims: [] }]));
    for (let rep = 0; rep < reps; rep++) {
      for (const [cname, setup, ctxOpts] of conds) {
        const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, colorScheme: 'dark', ...ctxOpts });
        const page = await ctx.newPage();
        await page.goto(`${base}#${hash}`, { waitUntil: 'networkidle' });
        await page.locator('.app').waitFor();
        await setup(page);
        await page.waitForTimeout(3000); // settle: fonts, layout, fade-ins
        const anims = await page.evaluate(() =>
          document.getAnimations().filter((a) => a.playState === 'running' && a.effect?.getComputedTiming().iterations === Infinity).length,
        );
        const c0 = await cpu();
        const t0 = Date.now();
        await page.waitForTimeout(secs * 1000);
        const c1 = await cpu();
        const dt = (Date.now() - t0) / 1000;
        const d = (k) => ((c1[k] ?? 0) - (c0[k] ?? 0)) / dt * 100;
        const total = Object.keys(c1).reduce((a, k) => a + d(k), 0);
        const r = res[cname];
        r.total.push(total);
        r.renderer.push(d('renderer'));
        r.gpu.push(d('gpu'));
        r.browser.push(d('browser'));
        r.anims.push(anims);
        await ctx.close();
      }
    }
    console.log(`## route ${rname} (${hash}): ${reps} reps x ${secs} s per condition, interleaved; CPU % of one core, summed over browser+renderer+gpu(+utility) processes`);
    for (const [cname] of conds) {
      const r = res[cname];
      console.log(`${cname.padEnd(38)} total ${dist_(r.total)} | renderer p50 ${pct([...r.renderer].sort((a, b) => a - b), 0.5).toFixed(1)} gpu p50 ${pct([...r.gpu].sort((a, b) => a - b), 0.5).toFixed(1)} browser p50 ${pct([...r.browser].sort((a, b) => a - b), 0.5).toFixed(1)} | running infinite animations: ${r.anims.join(',')}`);
    }
  }
  await browser.close();
  await server.close();
}

banner();
if (cmd === 'bundle') bundle();
else if (cmd === 'coldstart') await coldstart(Number(process.argv[3] ?? 15));
else if (cmd === 'idle') await idle(Number(process.argv[3] ?? 4), Number(process.argv[4] ?? 20));
else console.error('usage: ui_bench.mjs bundle | coldstart [runs] | idle [reps] [secs]');
