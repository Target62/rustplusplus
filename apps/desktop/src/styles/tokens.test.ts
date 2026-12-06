/**
 * Accessibility guard for the color tokens: every text token must reach WCAG AA (4.5:1) on every
 * surface it is used on. Parses tokens.css directly so the test fails when a token is changed.
 */
import { describe, expect, it } from 'vitest';
import css from './tokens.css?raw';

function token(name: string): string {
  const m = new RegExp(`--${name}:\\s*(#[0-9a-fA-F]{6})\\b`).exec(css);
  if (!m?.[1]) throw new Error(`token --${name} not found or not a hex color`);
  return m[1];
}

function luminance(hex: string): number {
  const channels = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
  const [r = 0, g = 0, b = 0] = channels.map((c) =>
    c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4,
  );
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x) as [number, number];
  return (hi + 0.05) / (lo + 0.05);
}

const SURFACES = ['bg-0', 'bg-1', 'surface-1', 'surface-2', 'surface-3'];
const TEXT = [
  'text-1',
  'text-2',
  'text-3',
  'volt-text',
  'rec-text',
  'success-text',
  'warn-text',
  'info-text',
];

describe('color tokens meet WCAG AA', () => {
  it('computes contrast correctly', () => {
    expect(contrast('#ffffff', '#000000')).toBeCloseTo(21, 5);
  });

  for (const fg of TEXT) {
    for (const bg of SURFACES) {
      it(`--${fg} on --${bg} ≥ 4.5:1`, () => {
        expect(contrast(token(fg), token(bg))).toBeGreaterThanOrEqual(4.5);
      });
    }
  }

  it('ink on the volt accent ≥ 4.5:1 (primary buttons, score badges)', () => {
    for (const bg of ['volt', 'volt-hover', 'volt-press']) {
      expect(contrast(token('volt-ink'), token(bg))).toBeGreaterThanOrEqual(4.5);
    }
  });

  it('tertiary text stays readable on the hover surface used by disabled primaries', () => {
    expect(contrast(token('text-3'), token('surface-3'))).toBeGreaterThanOrEqual(4.5);
  });
});
