// Copies the golden contract fixtures (tests/integration/fixtures/contracts, written by the
// csl-contracts Rust types) into src/api/__fixtures__/contracts, which the decoder tests import.
// desktop/ is skipped (desktop-only commands and events; apps/desktop validates those in place).
// Files that no longer exist in the golden set are removed.
//
//   pnpm fixtures:sync
//
// src/api/__tests__/fixturesSync.test.ts fails when the copy has drifted (code review M-4).
import { copyFileSync, mkdirSync, readdirSync, rmSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const golden = path.resolve(root, '../../tests/integration/fixtures/contracts');
const local = path.join(root, 'src/api/__fixtures__/contracts');
const SKIP = new Set(['desktop']);

function walk(dir, rel = '') {
  return readdirSync(dir).flatMap((name) => {
    const r = rel ? `${rel}/${name}` : name;
    if (!rel && SKIP.has(name)) return [];
    const full = path.join(dir, name);
    if (statSync(full).isDirectory()) return walk(full, r);
    return name.endsWith('.json') ? [r] : [];
  });
}

const wanted = new Set(walk(golden));
let copied = 0;
for (const rel of wanted) {
  const to = path.join(local, rel);
  mkdirSync(path.dirname(to), { recursive: true });
  copyFileSync(path.join(golden, rel), to);
  copied += 1;
}
let removed = 0;
for (const rel of walk(local)) {
  if (!wanted.has(rel)) {
    rmSync(path.join(local, rel));
    removed += 1;
  }
}
console.log(`synced ${copied} golden contract fixtures (${removed} stale removed)`);
