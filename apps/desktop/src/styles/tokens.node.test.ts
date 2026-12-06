/**
 * Theme token checks for the CSL / 8v8.gg brand (docs/brand/CSL-BRAND.md), ported from
 * apps/admin/src/styles/__tests__/tokens.test.ts:
 *  - csl-tokens.css is byte-identical to the admin copy (the two apps cannot drift);
 *  - every text token meets WCAG AA (4.5:1) on every surface, ink on accents, focus >= 3:1;
 *  - every var(--x) used anywhere in the desktop UI is defined (no leftovers from the Volt theme);
 *  - no Volt / lime / notch / Barlow / Press Start 2P reference remains; fonts are bundled.
 */
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

// `pnpm test` runs in apps/desktop.
const root = process.cwd();
const read = (rel: string) => readFileSync(join(root, rel), 'utf8');
const shared = read('src/styles/csl-tokens.css');
const app = read('src/styles/tokens.css');

function customProps(css: string): Map<string, string> {
  const m = new Map<string, string>();
  const noComments = css.replace(/\/\*[\s\S]*?\*\//g, '');
  // only the first :root block (the reduced-motion override just zeroes durations)
  const block = /:root\s*\{([\s\S]*?)\n\}/.exec(noComments)?.[1] ?? '';
  for (const d of block.matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) {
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
    ['--accent-soft/surface-1', over(color('--accent-soft'), base)],
    ['--secondary-soft/surface-1', over(color('--secondary-soft'), base)],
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
];

describe('csl-tokens.css is shared verbatim with apps/admin', () => {
  it('is byte-identical to apps/admin/src/styles/csl-tokens.css', () => {
    const mine = readFileSync(join(root, 'src/styles/csl-tokens.css'));
    const admin = readFileSync(join(root, '..', 'admin', 'src', 'styles', 'csl-tokens.css'));
    expect(mine.equals(admin)).toBe(true);
  });

  it('is imported before the app tokens, fonts first', () => {
    const main = read('src/main.tsx');
    const order = ['csl-tokens.css', 'fonts.css', 'tokens.css', 'base.css'].map((f) =>
      main.indexOf(`./styles/${f}'`),
    );
    expect(order.every((i) => i >= 0)).toBe(true);
    expect([...order].sort((a, b) => a - b)).toEqual(order);
  });

  it('the app layer only adds tokens; it never redefines a brand token', () => {
    const own = [...customProps(app).keys()];
    expect(own.filter((k) => customProps(shared).has(k))).toEqual([]);
  });
});

describe('brand palette and semantics (brief §1/§2)', () => {
  it.each([
    ['--csl-red', '#e01e2b'],
    ['--csl-red-hot', '#ff2b3a'],
    ['--csl-blue', '#2058e0'],
    ['--csl-gold', '#f5c832'],
    ['--csl-bg-0', '#07080b'],
    ['--csl-surface-1', '#0f1218'],
  ])('%s is %s', (name, hex) => {
    expect(tokens.get(name)).toBe(hex);
  });

  it('red primary, blue secondary, measured AA text variants, white ink on red', () => {
    expect(resolve('--accent')).toBe('#e01e2b');
    expect(resolve('--secondary')).toBe('#2058e0');
    expect(resolve('--accent-text')).toBe('#ff5964');
    expect(resolve('--secondary-text')).toBe('#6f9bff');
    expect(resolve('--text-3')).toBe('#8b93a1');
    expect(resolve('--accent-ink')).toBe('#ffffff');
    expect(resolve('--focus')).toBe('#ff2b3a');
  });

  it('uses the brief type roles', () => {
    expect(resolve('--font-ui')).toMatch(/^'Inter Variable'/);
    expect(resolve('--font-display')).toMatch(/^'Roboto Condensed'/);
    expect(resolve('--font-accent')).toMatch(/^'Kaushan Script'/);
  });

  it('cards are hard-edged (6-8 px radius, brief §3)', () => {
    const lg = parseInt(resolve('--r-lg'), 10);
    expect(lg).toBeGreaterThanOrEqual(6);
    expect(lg).toBeLessThanOrEqual(8);
  });
});

describe('WCAG AA contrast', () => {
  it('computes contrast correctly', () => {
    expect(contrast([255, 255, 255, 1], [0, 0, 0, 1])).toBeCloseTo(21, 5);
  });

  for (const t of TEXT_TOKENS) {
    it(`${t} >= 4.5:1 on every surface`, () => {
      for (const [s, bg] of surfaces()) {
        expect(contrast(color(t), bg), `${t} on ${s}`).toBeGreaterThanOrEqual(4.5);
      }
    });
  }

  it('ink on filled accents >= 4.5:1 (buttons default/hover/pressed, high score badge)', () => {
    for (const bg of ['--accent', '--accent-hover', '--accent-press', '--danger']) {
      expect(contrast(color('--accent-ink'), color(bg)), bg).toBeGreaterThanOrEqual(4.5);
    }
    expect(contrast(color('--secondary-ink'), color('--secondary'))).toBeGreaterThanOrEqual(4.5);
  });

  it('focus ring >= 3:1 on every surface (WCAG 1.4.11)', () => {
    for (const [s, bg] of surfaces()) {
      expect(contrast(color('--focus'), bg), s).toBeGreaterThanOrEqual(3);
    }
  });

  it("the brief's raw text-3 (#6b7280) is disabled-only", () => {
    expect(contrast(color('--csl-text-3'), color('--surface-1'))).toBeLessThan(4.5);
    expect(resolve('--text-disabled')).toBe('#6b7280');
  });
});

function walk(dir: string): string[] {
  return readdirSync(join(root, dir), { withFileTypes: true }).flatMap((e) => {
    const rel = `${dir}/${e.name}`;
    if (e.isDirectory()) return e.name === '__fixtures__' ? [] : walk(rel);
    return [rel];
  });
}
const sources = walk('src').filter((f) => /\.(css|tsx?|svg)$/.test(f) && !/\.test\.tsx?$/.test(f));

describe('no Volt leftovers', () => {
  it('every var(--token) used by the desktop UI is defined', () => {
    // --pct is set inline per element (slider fill).
    const inline = new Set(['--pct']);
    const missing: string[] = [];
    for (const f of sources) {
      for (const m of read(f).matchAll(/var\((--[\w-]+)/g)) {
        const name = m[1] ?? '';
        if (!tokens.has(name) && !inline.has(name)) missing.push(`${f}: ${name}`);
      }
    }
    expect(missing).toEqual([]);
  });

  it('no lime / volt / notch / Barlow / Press Start 2P / Medal references remain', () => {
    const files = [...sources, 'index.html', 'package.json', 'scripts/render-icons.cjs'];
    const hits = files.filter((f) =>
      // A quoted 'Press Start 2P' would be a font-family use; the brief's ban may be named in comments.
      /volt|\blime\b|#cbf23d|203 242 61|notch|barlow|'press start|medal/i.test(read(f)),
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
    // No other stylesheet declares fonts or loads anything remote.
    for (const f of sources.filter((x) => x.endsWith('.css') && !x.endsWith('fonts.css'))) {
      const css = read(f).replace(/\/\*[\s\S]*?\*\//g, '');
      expect(css, f).not.toMatch(/@font-face|@import|https?:\/\//);
    }
  });

  it('motion respects prefers-reduced-motion and pauses while the window is hidden', () => {
    const base = read('src/styles/base.css');
    expect(base).toMatch(/prefers-reduced-motion: reduce/);
    expect(base).toMatch(/:root\[data-motion='paused'\][\s\S]*animation-play-state: paused/);
  });
});
