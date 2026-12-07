/**
 * ADR-0015 amendment 2: "Official CSL partner" in the installer pages and the Windows
 * "Apps & features" entry, with the product name unchanged and no Facepunch/EAC endorsement.
 */
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { PARTNER_DESCRIPTOR } from './partner';

const tauriDir = join(process.cwd(), 'src-tauri');

interface Bundle {
  publisher?: string;
  shortDescription?: string;
  longDescription?: string;
  copyright?: string;
  windows?: { nsis?: { installerHooks?: string } };
}

const conf = JSON.parse(readFileSync(join(tauriDir, 'tauri.conf.json'), 'utf8')) as {
  productName: string;
  bundle: Bundle;
};

describe('installer branding', () => {
  it('keeps the product name', () => {
    expect(conf.productName).toBe('CSL Capture');
  });

  it('carries the partner line in the bundle metadata', () => {
    const { publisher, shortDescription, longDescription, copyright } = conf.bundle;
    for (const field of [publisher, shortDescription, longDescription, copyright]) {
      expect(field).toContain(PARTNER_DESCRIPTOR);
    }
  });

  it('shows the partner line on the NSIS welcome and finish pages', () => {
    const hooks = conf.bundle.windows?.nsis?.installerHooks;
    expect(hooks).toBeTruthy();
    const nsh = readFileSync(join(tauriDir, hooks ?? ''), 'utf8');
    expect(nsh).toMatch(/^!define MUI_WELCOMEPAGE_TEXT ".*official CSL partner/im);
    expect(nsh).toMatch(/!define MUI_FINISHPAGE_TEXT ".*Official CSL partner/);
  });

  it('never implies Facepunch or Easy Anti-Cheat endorsement', () => {
    // Shown strings only: the `!define` page texts, not the `;` comments.
    const shown = readFileSync(join(tauriDir, 'windows', 'installer-hooks.nsh'), 'utf8')
      .split('\n')
      .filter((l) => l.trim().startsWith('!define'))
      .join('\n');
    const texts = [JSON.stringify(conf.bundle), shown];
    for (const text of texts) {
      for (const m of text.matchAll(/[^."]*\b(Facepunch|Easy Anti-Cheat|EAC)\b[^."]*/g)) {
        expect(m[0]).toMatch(/not affiliated with or endorsed by/);
      }
    }
  });
});
