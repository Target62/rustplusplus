// Fails the build if any dev-fixture marker string leaked into dist/ (CLAUDE.md: no fake data
// in production builds). Markers are strings that exist only in src/fixtures/**.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';

const MARKERS = [
  'fixture-refresh',
  'fixture-access',
  'fixtureSecretDoNotUse',
  'CSL Spring Cup',
  'Alpha Wolves',
  'Kestrel',
  'DEV FIXTURES',
  'fixtureFetch',
  '__fixture_video__',
];

function* walk(dir) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) yield* walk(p);
    else if (/\.(js|css|html|map|json)$/.test(name)) yield p;
  }
}

const hits = [];
for (const file of walk(new URL('../dist', import.meta.url).pathname)) {
  const text = readFileSync(file, 'utf8');
  for (const m of MARKERS) if (text.includes(m)) hits.push(`${file}: ${m}`);
}
if (hits.length > 0) {
  console.error(`Fixture strings found in production bundle:\n${hits.join('\n')}`);
  process.exit(1);
}
console.log(`check-no-fixtures: dist/ is clean (${MARKERS.length} markers checked)`);
