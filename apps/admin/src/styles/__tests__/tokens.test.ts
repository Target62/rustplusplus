import { describe, expect, it } from 'vitest';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

/*
 * Theme token checks for the CSL / 8v8.gg brand (docs/brand/CSL-BRAND.md):
 *  - csl-tokens.css carries the brief's palette and stays portable (copyable to apps/desktop);
 *  - every text token meets WCAG AA (4.5:1) on every surface, ink on accents, focus >= 3:1;
 *  - every var(--x) used anywhere in the console is defined (no leftovers from the Volt theme);
 *  - no Volt / lime / notch / Press Start 2P reference remains.
 */

// `pnpm test` runs in apps/admin.
const adminRoot = process.cwd();
const read = (rel: string) => readFileSync(join(adminRoot, rel), 'utf8');
const shared = read('src/styles/csl-tokens.css');
const app = read('src/styles/tokens.css');

function customProps(css: string): Map<string, string> {
  const m = new Map<string, string>();
  const noComments = css.replace(/\/\*[\s\S]*?\*\//g, '');
  // only the first :root block (the reduced-motion override just zeroes durations)
  const root = /:root\s*\{([\s\S]*?)\n\}/.exec(noComments)?.[1] ?? '';
  for (const d of root.matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) {
    if (d[1] && d[2]) m.set(d[1], d[2].trim().replace(/\s+/g, ' '));
  }
  return m;
}
const tokens = new Map([...customProps(shared), ...customProps(app)]);

function resolve(name: string, depth = 0): string {
  const v = tokens.get(name);
  if (v === undefined) throw new Error(`undefined token ${name}`);
  if (depth > 10) throw new Error(`token cycle at ${name}`);
  const ref = /^var\((--[\w-]+)\)$/.exec(v);
  return ref?.[1] ? resolve(ref[1], depth + 1) : v;
}

type RGBA = [number, number, number, number];
function parseColor(v: string): RGBA {
  const hex = /^#([0-9a-f]{6})$/i.exec(v);
  if (hex?.[1]) {
    const n = parseInt(hex[1], 16);
    return [(n >> 16) & 255, (n >> 8) & 255, n & 255, 1];
  }
  const rgb = /^rgb\((\d+) (\d+) (\d+) \/ ([\d.]+)(%?)\)$/.exec(v);
  if (rgb) {
    const a = Number(rgb[4]) / (rgb[5] ? 100 : 1);
    return [Number(rgb[1]), Number(rgb[2]), Number(rgb[3]), a];
  }
  throw new Error(`unsupported colour ${v}`);
}
const color = (name: string) => parseColor(resolve(name));
function over(fg: RGBA, bg: RGBA): RGBA {
  const a = fg[3];
  return [0, 1, 2].map((i) => (fg[i] ?? 0) * a + (bg[i] ?? 0) * (1 - a)).concat(1) as RGBA;
}
function luminance([r, g, b]: RGBA): number {
  const lin = (c: number) => {
    const s = c / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}
function contrast(a: RGBA, b: RGBA): number {
  const [x, y] = [luminance(a), luminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

const SOLID_SURFACES = [
  '--bg-0',
  '--bg-1',
  '--surface-1',
  '--surface-2',
  '--surface-3',
  '--surface-4',
];
/** Every background text sits on: solid surfaces plus tinted rows/pills composited on surface-1. */
function surfaces(): [string, RGBA][] {
  const base = color('--surface-1');
  return [
    ...SOLID_SURFACES.map((s): [string, RGBA] => [s, color(s)]),
    ['--accent-faint/surface-1', over(color('--accent-faint'), base)],
    ['--accent-soft/surface-1', over(color('--accent-soft'), base)],
  ];
}
const TEXT_TOKENS = [
  '--text-1',
  '--text-2',
  '--text-3',
  '--accent-text',
  '--secondary-text',
  '--danger-text',
  '--live-text',
  '--success-text',
  '--warn-text',
  '--info-text',
  '--st-pending',
  '--st-approved',
  '--st-rejected',
  '--st-edit',
  '--st-live',
  '--st-info',
];

describe('csl-tokens.css: brand palette (brief §1)', () => {
  it.each([
    ['--csl-bg-0', '#07080b'],
    ['--csl-bg-1', '#0a0d13'],
    ['--csl-surface-1', '#0f1218'],
    ['--csl-surface-2', '#12151c'],
    ['--csl-border', '#232a34'],
    ['--csl-red', '#e01e2b'],
    ['--csl-red-hot', '#ff2b3a'],
    ['--csl-blue', '#2058e0'],
    ['--csl-gold', '#f5c832'],
    ['--csl-success', '#37d05a'],
    ['--csl-warn', '#e8b23c'],
    ['--csl-text', '#f3f4f6'],
    ['--csl-text-2', '#9ca3af'],
  ])('%s is %s', (name, hex) => {
    expect(tokens.get(name)).toBe(hex);
  });

  it('maps semantics onto the brand: red primary, blue secondary, gold crown, brief surfaces', () => {
    expect(resolve('--accent')).toBe('#e01e2b');
    expect(resolve('--secondary')).toBe('#2058e0');
    expect(resolve('--crown')).toBe('#f5c832');
    expect(resolve('--bg-0')).toBe('#07080b');
    expect(resolve('--bg-1')).toBe('#0a0d13');
    expect(resolve('--surface-1')).toBe('#0f1218');
    expect(resolve('--surface-2')).toBe('#12151c');
    expect(resolve('--line-2')).toBe('#232a34');
  });

  it('uses the brief type roles and never Press Start 2P', () => {
    expect(resolve('--font-ui')).toMatch(/^'Inter Variable'/);
    expect(resolve('--font-display')).toMatch(/^'Roboto Condensed'/);
    expect(resolve('--font-accent')).toMatch(/^'Kaushan Script'/);
    expect(resolve('--display-weight')).toBe('700');
    expect(resolve('--display-weight-heavy')).toBe('800');
  });

  it('is portable: only custom properties, no url(), no @font-face, no app selectors', () => {
    const body = shared.replace(/\/\*[\s\S]*?\*\//g, '');
    expect(body).not.toMatch(/url\(/);
    expect(body).not.toMatch(/@font-face|@import/);
    const selectors = [...body.matchAll(/([^{}]+)\{/g)].map((m) => (m[1] ?? '').trim());
    expect(selectors.every((s) => s === ':root' || s.startsWith('@media'))).toBe(true);
  });

  it('cards are hard-edged (6-8 px radius, brief §3)', () => {
    const lg = parseInt(resolve('--r-lg'), 10);
    expect(lg).toBeGreaterThanOrEqual(6);
    expect(lg).toBeLessThanOrEqual(8);
  });
});

describe('WCAG AA contrast', () => {
  for (const t of TEXT_TOKENS) {
    it(`${t} >= 4.5:1 on every surface`, () => {
      for (const [s, bg] of surfaces()) {
        expect(contrast(color(t), bg), `${t} on ${s}`).toBeGreaterThanOrEqual(4.5);
      }
    });
  }

  it('ink on filled accents >= 4.5:1 (default, hover and pressed)', () => {
    for (const bg of ['--accent', '--accent-hover', '--accent-press']) {
      expect(contrast(color('--accent-ink'), color(bg)), bg).toBeGreaterThanOrEqual(4.5);
    }
    expect(contrast(color('--secondary-ink'), color('--secondary'))).toBeGreaterThanOrEqual(4.5);
    expect(contrast(color('--crown-ink'), color('--crown'))).toBeGreaterThanOrEqual(4.5);
  });

  it('focus ring >= 3:1 on every surface (WCAG 1.4.11)', () => {
    for (const [s, bg] of surfaces()) {
      expect(contrast(color('--focus'), bg), s).toBeGreaterThanOrEqual(3);
    }
  });

  it("documents that the brief's text-3 (#6b7280) is not AA on panels, so it is disabled-only", () => {
    expect(contrast(color('--csl-text-3'), color('--surface-1'))).toBeLessThan(4.5);
    expect(resolve('--text-disabled')).toBe('#6b7280');
    expect(resolve('--text-3')).not.toBe('#6b7280');
  });
});

function walk(dir: string): string[] {
  return readdirSync(join(adminRoot, dir), { withFileTypes: true }).flatMap((e) => {
    const rel = `${dir}/${e.name}`;
    if (e.isDirectory()) return e.name === '__fixtures__' ? [] : walk(rel);
    return [rel];
  });
}
const sources = walk('src').filter((f) => /\.(css|tsx?)$/.test(f) && !f.includes('__tests__'));

describe('no Volt leftovers', () => {
  it('every var(--token) used by the console is defined', () => {
    const missing: string[] = [];
    for (const f of sources) {
      for (const m of read(f).matchAll(/var\((--[\w-]+)/g)) {
        const name = m[1] ?? '';
        if (!tokens.has(name) && !name.startsWith('--dot')) missing.push(`${f}: ${name}`);
      }
    }
    expect(missing).toEqual([]);
  });

  it('no lime / volt / notch / Barlow / Press Start 2P references remain', () => {
    const files = [...sources, 'index.html', 'public/favicon.svg', 'src/assets/brand/mark.svg'];
    const hits = files.filter((f) =>
      /volt|lime|#cbf23d|203 242 61|notch|barlow|'press start 2p'/i.test(read(f)),
    );
    expect(hits).toEqual([]);
  });

  it('fonts come from bundled @fontsource packages only (no CDN)', () => {
    const fonts = read('src/styles/fonts.css').replace(/\/\*[\s\S]*?\*\//g, '');
    const urls = [...fonts.matchAll(/url\('([^']+)'\)/g)].map((m) => m[1] ?? '');
    expect(urls.length).toBeGreaterThan(0);
    for (const u of urls) expect(u).toMatch(/^@fontsource(-variable)?\/[\w-]+\/files\/.+\.woff2$/);
    expect(fonts).toMatch(/'Roboto Condensed'[\s\S]*font-weight: 800/);
    expect(fonts).toMatch(/'Kaushan Script'/);
  });
});
