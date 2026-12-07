/** SEC-215: the brand art copy step refuses symlinks, escapes, non-WebP and oversized files. */
import {
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import {
  BRAND_ASSETS,
  MAX_ART_BYTES,
  isWebp,
  readBrandArt,
  writeBrandArt,
} from '../../../../vite.config';

describe('brand sources', () => {
  it('every real source passes the copy-step checks', () => {
    for (const from of Object.values(BRAND_ASSETS)) {
      expect(isWebp(readBrandArt(from)), from).toBe(true);
    }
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

  it('accepts a regular WebP inside the folder and returns its exact bytes', () => {
    const art = fixture();
    expect(readBrandArt('maps/ok.webp', art).equals(webp())).toBe(true);
  });

  it('refuses symlinks, files outside the folder and non-WebP bytes', () => {
    const art = fixture();
    symlinkSync(join(dir, 'secret.txt'), join(art, 'maps', 'link.webp'));
    symlinkSync(dir, join(art, 'escape'));
    expect(() => readBrandArt('maps/link.webp', art)).toThrow(/symlink/);
    expect(() => readBrandArt('escape/secret.txt', art)).toThrow(/inside assets/);
    expect(() => readBrandArt('../secret.txt', art)).toThrow(/inside assets/);
    expect(() => readBrandArt('maps/fake.webp', art)).toThrow(/not a WebP/);
    expect(() => readBrandArt('maps/missing.webp', art)).toThrow(/missing/);
  });

  it('refuses oversized art', () => {
    const art = fixture();
    writeFileSync(
      join(art, 'maps', 'big.webp'),
      Buffer.concat([webp(), Buffer.alloc(MAX_ART_BYTES)]),
    );
    expect(() => readBrandArt('maps/big.webp', art)).toThrow(/must be <=/);
  });
});

describe('brand copy destination (SEC-310)', () => {
  let dir = '';
  afterEach(() => {
    if (dir) rmSync(dir, { recursive: true, force: true });
    dir = '';
  });

  it('replaces a destination symlink instead of writing through it', () => {
    dir = mkdtempSync(join(tmpdir(), 'csl-brand-dest-'));
    const victim = join(dir, 'victim.txt');
    writeFileSync(victim, 'untouched');
    const dest = join(dir, 'out.webp');
    symlinkSync(victim, dest);
    writeBrandArt(dest, Buffer.from('RIFF....WEBP'));
    expect(readFileSync(victim, 'utf8')).toBe('untouched');
    expect(lstatSync(dest).isFile()).toBe(true);
    expect(readFileSync(dest, 'utf8')).toBe('RIFF....WEBP');
  });

  it('replaces a dangling symlink and a directory, and overwrites a regular file', () => {
    dir = mkdtempSync(join(tmpdir(), 'csl-brand-dest-'));
    const dangling = join(dir, 'dangling.webp');
    symlinkSync(join(dir, 'nowhere'), dangling);
    writeBrandArt(dangling, Buffer.from('a'));
    expect(existsSync(join(dir, 'nowhere'))).toBe(false);
    expect(lstatSync(dangling).isFile()).toBe(true);
    const asDir = join(dir, 'dir.webp');
    mkdirSync(asDir);
    writeBrandArt(asDir, Buffer.from('b'));
    expect(readFileSync(asDir, 'utf8')).toBe('b');
    writeBrandArt(asDir, Buffer.from('c'));
    expect(readFileSync(asDir, 'utf8')).toBe('c');
  });
});
