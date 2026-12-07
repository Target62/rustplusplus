/**
 * Drift check (code review M-4): `src/api/__fixtures__/contracts` must be a byte-identical copy
 * of the golden fixtures in `tests/integration/fixtures/contracts` (written by the csl-contracts
 * Rust types), except `desktop/`. Otherwise the decoder tests would keep passing against a stale
 * copy while the backend's wire format moved on. Fix a failure with `pnpm fixtures:sync`.
 */
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

// `pnpm test` runs in apps/admin.
const golden = join(process.cwd(), '..', '..', 'tests', 'integration', 'fixtures', 'contracts');
const local = join(process.cwd(), 'src', 'api', '__fixtures__', 'contracts');
const SKIP = new Set(['desktop']);

function walk(dir: string, rel = ''): string[] {
  return readdirSync(dir).flatMap((name) => {
    const r = rel ? `${rel}/${name}` : name;
    if (!rel && SKIP.has(name)) return [];
    const full = join(dir, name);
    if (statSync(full).isDirectory()) return walk(full, r);
    return name.endsWith('.json') ? [r] : [];
  });
}

const goldenFiles = walk(golden).sort();
const localFiles = walk(local).sort();

describe('golden contract fixtures are in sync (run `pnpm fixtures:sync`)', () => {
  it('finds the golden set', () => {
    expect(goldenFiles.length).toBeGreaterThan(100);
  });

  it('no golden file is missing from src/api/__fixtures__/contracts', () => {
    expect(goldenFiles.filter((f) => !localFiles.includes(f))).toEqual([]);
  });

  it('no stale copy remains', () => {
    expect(localFiles.filter((f) => !goldenFiles.includes(f))).toEqual([]);
  });

  it('every copy is byte-identical to its golden file', () => {
    const differ = goldenFiles.filter(
      (f) =>
        localFiles.includes(f) &&
        !readFileSync(join(golden, f)).equals(readFileSync(join(local, f))),
    );
    expect(differ).toEqual([]);
  });
});
