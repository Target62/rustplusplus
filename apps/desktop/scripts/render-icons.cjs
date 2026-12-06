// Renders the CSL Capture app icon (src/assets/brand/app-icon.svg: black tile, crown, CSL-red
// capture badge) into the PNG sources used for the Tauri bundle icons and the two tray icon
// states. Run: `node scripts/render-icons.cjs`, then
// `pnpm tauri icon src-tauri/icons/source-1024.png` to regenerate the platform icon set.
// Uses the preinstalled Playwright (resolved via NODE_PATH); never downloads browsers.
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require('playwright');

const root = path.resolve(__dirname, '..');
const icon = fs.readFileSync(path.join(root, 'src/assets/brand/app-icon.svg'), 'utf8');

const RED = '#E01E2B';
const GOLD = '#F5C832';
for (const c of [RED, GOLD]) {
  if (!icon.includes(c))
    throw new Error(`app-icon.svg no longer uses ${c}; update render-icons.cjs`);
}

/** Tray "idle": grey badge and crown so the buffer-off state is obvious in the notification area. */
const idle = icon.replaceAll(RED, '#5B6270').replaceAll(GOLD, '#9CA3AF');
/** Tray "recording": full-colour icon plus a red-hot live dot on a black ring. */
const recording = icon.replace(
  '</svg>',
  '<circle cx="52" cy="52" r="12" fill="#07080B"/><circle cx="52" cy="52" r="8.5" fill="#FF2B3A"/></svg>',
);

const jobs = [
  { svg: icon, size: 1024, out: 'src-tauri/icons/source-1024.png' },
  { svg: idle, size: 32, out: 'src-tauri/icons/tray/idle.png' },
  { svg: recording, size: 32, out: 'src-tauri/icons/tray/recording.png' },
  { svg: idle, size: 64, out: 'src-tauri/icons/tray/idle@2x.png' },
  { svg: recording, size: 64, out: 'src-tauri/icons/tray/recording@2x.png' },
];

(async () => {
  const browser = await chromium.launch();
  try {
    for (const job of jobs) {
      const page = await browser.newPage({
        viewport: { width: job.size, height: job.size },
        deviceScaleFactor: 1,
      });
      const html = `<html><body style="margin:0;background:transparent">${job.svg.replace(
        '<svg ',
        `<svg width="${job.size}" height="${job.size}" `,
      )}</body></html>`;
      await page.setContent(html);
      await page.screenshot({ path: path.join(root, job.out), omitBackground: true });
      await page.close();
      console.log('wrote', job.out);
    }
  } finally {
    await browser.close();
  }
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
