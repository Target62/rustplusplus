/**
 * The CSL art copy step (vite.config.ts `cslBrandAssets`) and the images the UI references must
 * agree, every source must exist in assets/brand/csl and stay <= 400 KB (brief §8).
 */
import {
  existsSync,
  linkSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import {
  BRAND_ASSETS,
  BRAND_OUT_DIR,
  MAX_ART_BYTES,
  isWebp,
  readBrandArt,
  writeBrandArt,
} from '../../../vite.config';
import { FORMAT_BANNERS, LEAGUE_BACKGROUND, MAP_ART, OPERATOR_ART } from './assets';
import { TIER_ART } from './TierBadge';

// `pnpm test` runs in apps/desktop; the art lives at the repository root.
const repoArt = (rel: string) => join(process.cwd(), '..', '..', 'assets', 'brand', 'csl', rel);

describe('brand assets', () => {
  const used = [
    LEAGUE_BACKGROUND,
    OPERATOR_ART,
    ...Object.values(FORMAT_BANNERS).map((b) => b.file),
    ...Object.values(MAP_ART),
    ...Object.values(TIER_ART),
  ];

  it('every image the UI references is copied by the build step', () => {
    for (const name of used) expect(Object.keys(BRAND_ASSETS)).toContain(name);
  });

  it('every copied file exists in assets/brand/csl and is a WebP <= 400 KB', () => {
    expect(MAX_ART_BYTES).toBe(400 * 1024);
    for (const from of Object.values(BRAND_ASSETS)) {
      const file = repoArt(from);
      expect(existsSync(file), from).toBe(true);
      expect(from.endsWith('.webp')).toBe(true);
      expect(statSync(file).size, from).toBeLessThanOrEqual(MAX_ART_BYTES);
    }
  });

  it('every source passes the copy-step checks (SEC-215)', () => {
    for (const from of Object.values(BRAND_ASSETS)) {
      expect(isWebp(readBrandArt(from)), from).toBe(true);
    }
  });

  it('the copied files are git-ignored, never committed twice', () => {
    const ignore = readFileSync(join(process.cwd(), '.gitignore'), 'utf8');
    expect(ignore).toMatch(/^public\/brand\/?$/m);
  });
});

describe('brand copy hardening (SEC-215)', () => {
  let dir = '';
  afterEach(() => {
    if (dir) rmSync(dir, { recursive: true, force: true });
    dir = '';
  });

  const webp = () => {
    const b = Buffer.alloc(64);
    b.write('RIFF', 0, 'ascii');
    b.writeUInt32LE(56, 4);
    b.write('WEBP', 8, 'ascii');
    return b;
  };

  function fixture() {
    dir = mkdtempSync(join(tmpdir(), 'csl-brand-'));
    const art = join(dir, 'art');
    mkdirSync(join(art, 'maps'), { recursive: true });
    writeFileSync(join(art, 'maps', 'ok.webp'), webp());
    writeFileSync(join(art, 'maps', 'fake.webp'), Buffer.from('<svg/> not a webp at all'));
    writeFileSync(join(dir, 'secret.txt'), 'outside the art folder');
    return art;
  }

  it('accepts a regular WebP inside the folder', () => {
    const art = fixture();
    expect(readBrandArt('maps/ok.webp', art).length).toBe(64);
  });

  it('refuses symlinks, files outside the folder and non-WebP bytes', () => {
    const art = fixture();
    symlinkSync(join(dir, 'secret.txt'), join(art, 'maps', 'link.webp'));
    symlinkSync(dir, join(art, 'escape'));
    expect(() => readBrandArt('maps/link.webp', art)).toThrow(/symlink/);
    expect(() => readBrandArt('escape/secret.txt', art)).toThrow(/inside assets/);
    expect(() => readBrandArt('maps/fake.webp', art)).toThrow(/not a WebP/);
    expect(() => readBrandArt('maps/missing.webp', art)).toThrow(/missing/);
  });

  it('refuses oversized art', () => {
    const art = fixture();
    const big = Buffer.concat([webp(), Buffer.alloc(MAX_ART_BYTES)]);
    writeFileSync(join(art, 'maps', 'big.webp'), big);
    expect(() => readBrandArt('maps/big.webp', art)).toThrow(/must be <=/);
  });
});

describe('brand copy destination (SEC-310)', () => {
  let dir = '';
  afterEach(() => {
    if (dir) rmSync(dir, { recursive: true, force: true });
    dir = '';
  });

  const art = Buffer.from('RIFF\u0000\u0000\u0000\u0000WEBP the copied art', 'latin1');

  /** `<tmp>/app` (the build's app folder) and `<tmp>/victim.txt` outside of it. */
  function setup() {
    dir = mkdtempSync(join(tmpdir(), 'csl-brand-out-'));
    const app = join(dir, 'app');
    mkdirSync(app);
    const victim = join(dir, 'victim.txt');
    writeFileSync(victim, 'must stay untouched');
    return { app, victim };
  }
  const dest = (app: string, name: string) => join(app, BRAND_OUT_DIR, name);

  it('creates the folders and writes the file', () => {
    const { app } = setup();
    writeBrandArt(app, `${BRAND_OUT_DIR}/ranks/rank-gold.webp`, art);
    expect(readFileSync(dest(app, 'ranks/rank-gold.webp'))).toEqual(art);
    // A second build replaces its own earlier copy.
    writeBrandArt(app, `${BRAND_OUT_DIR}/ranks/rank-gold.webp`, Buffer.from('RIFF....WEBP v2'));
    expect(readFileSync(dest(app, 'ranks/rank-gold.webp'), 'latin1')).toBe('RIFF....WEBP v2');
  });

  it('replaces a symlink at the destination and never writes through it', () => {
    const { app, victim } = setup();
    mkdirSync(join(app, BRAND_OUT_DIR), { recursive: true });
    symlinkSync(victim, dest(app, 'map-gobi.webp'));
    writeBrandArt(app, `${BRAND_OUT_DIR}/map-gobi.webp`, art);
    expect(readFileSync(victim, 'utf8')).toBe('must stay untouched');
    expect(lstatSync(dest(app, 'map-gobi.webp')).isSymbolicLink()).toBe(false);
    expect(readFileSync(dest(app, 'map-gobi.webp'))).toEqual(art);
  });

  it('replaces a dangling symlink without creating its target', () => {
    const { app } = setup();
    mkdirSync(join(app, BRAND_OUT_DIR), { recursive: true });
    const target = join(dir, 'created-elsewhere.webp');
    symlinkSync(target, dest(app, 'map-gobi.webp'));
    writeBrandArt(app, `${BRAND_OUT_DIR}/map-gobi.webp`, art);
    expect(existsSync(target)).toBe(false);
    expect(readFileSync(dest(app, 'map-gobi.webp'))).toEqual(art);
  });

  it('does not change a file the destination is hard-linked to', () => {
    const { app, victim } = setup();
    mkdirSync(join(app, BRAND_OUT_DIR), { recursive: true });
    linkSync(victim, dest(app, 'map-gobi.webp'));
    writeBrandArt(app, `${BRAND_OUT_DIR}/map-gobi.webp`, art);
    expect(readFileSync(victim, 'utf8')).toBe('must stay untouched');
    expect(readFileSync(dest(app, 'map-gobi.webp'))).toEqual(art);
  });

  it('refuses a linked folder on the way and a destination that is not a file', () => {
    const { app, victim } = setup();
    // public/brand itself is a link to a folder outside the app.
    mkdirSync(join(app, 'public'));
    const outside = join(dir, 'outside');
    mkdirSync(outside);
    symlinkSync(outside, join(app, BRAND_OUT_DIR));
    expect(() => writeBrandArt(app, `${BRAND_OUT_DIR}/map-gobi.webp`, art)).toThrow(
      /must be a real folder, not a link/,
    );
    expect(readdirSync(outside)).toEqual([]);
    rmSync(join(app, BRAND_OUT_DIR));
    // A folder where the file goes.
    mkdirSync(dest(app, 'map-gobi.webp'), { recursive: true });
    expect(() => writeBrandArt(app, `${BRAND_OUT_DIR}/map-gobi.webp`, art)).toThrow(
      /not a regular file/,
    );
    // Paths that would leave the folder.
    expect(() => writeBrandArt(app, '../victim.txt', art)).toThrow(/plain relative path/);
    expect(() => writeBrandArt(app, victim, art)).toThrow(/plain relative path/);
    expect(readFileSync(victim, 'utf8')).toBe('must stay untouched');
  });

  it('every copied name is a plain relative path under public/brand', () => {
    for (const name of Object.keys(BRAND_ASSETS)) {
      expect(
        name.split('/').every((p) => p !== '' && p !== '.' && p !== '..'),
        name,
      ).toBe(true);
    }
  });
});
