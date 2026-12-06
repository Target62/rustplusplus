// Fails the production build if any dev fixture data or the fixture adapter leaked into dist/.
// Also prints the bundle size breakdown reported in the agent report.
import { readdir, readFile, stat } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const dist = path.join(root, 'dist');

/** Strings that only exist in src/dev/** or src/lib/__fixtures__/**. */
const FORBIDDEN = [
  'DEV FIXTURES',
  'createFixtureTransport',
  'dev-fixture-clip',
  'Dev fixtures:',
  'Ember Wolves',
  'Northline',
  'Ironclad Collective',
  'Quarry Kings',
  'CSL Winter Cup',
  'KXRT-4QPL',
  'example.invalid',
  '76561198000000042',
];

async function walk(dir) {
  const out = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...(await walk(full)));
    else out.push(full);
  }
  return out;
}

const files = await walk(dist);
const problems = [];
let total = 0;
let totalGz = 0;
const rows = [];
for (const file of files) {
  const rel = path.relative(dist, file);
  const buf = await readFile(file);
  const size = (await stat(file)).size;
  total += size;
  const textual = /\.(js|css|html|json|svg|map)$/.test(file);
  const gz = textual ? gzipSync(buf).length : size;
  totalGz += gz;
  rows.push([rel, size, gz]);
  if (/\.(webm|mp4)$/.test(file)) problems.push(`${rel}: video asset in production bundle`);
  if (rel.includes('fixture')) problems.push(`${rel}: fixture file in production bundle`);
  if (textual) {
    const text = buf.toString('utf8');
    for (const needle of FORBIDDEN) {
      if (text.includes(needle)) problems.push(`${rel}: contains fixture string "${needle}"`);
    }
  }
}

const kb = (n) => `${(n / 1024).toFixed(1)} KiB`;
rows.sort((a, b) => b[1] - a[1]);
console.log('\nProduction bundle (dist/):');
for (const [rel, size, gz] of rows)
  console.log(`  ${rel.padEnd(52)} ${kb(size).padStart(11)}  gzip ${kb(gz).padStart(10)}`);
console.log(`  ${'total'.padEnd(52)} ${kb(total).padStart(11)}  gzip ${kb(totalGz).padStart(10)}`);

if (problems.length > 0) {
  console.error('\nDev fixtures leaked into the production bundle:\n  ' + problems.join('\n  '));
  process.exit(1);
}
console.log('\nOK: no dev fixture data in the production bundle.');
