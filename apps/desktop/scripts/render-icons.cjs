// Renders the CSL Capture mark (src/assets/brand/mark.svg) into the PNG sources used for the
// Tauri bundle icons and the two tray icon states. Run: `node scripts/render-icons.cjs`, then
// `pnpm tauri icon src-tauri/icons/source-1024.png` to regenerate the platform icon set.
// Uses the preinstalled Playwright (resolved via NODE_PATH); never downloads browsers.
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require('playwright');

const root = path.resolve(__dirname, '..');
const mark = fs.readFileSync(path.join(root, 'src/assets/brand/mark.svg'), 'utf8');

/** Tray "idle": desaturated mark so the buffer-off state is obvious in the notification area. */
const idle = mark.replace('#CBF23D', '#8C939E');
/** Tray "recording": full-colour mark with a red REC dot badge. */
const recording = mark.replace(
  '</svg>',
  '<circle cx="51" cy="51" r="12" fill="#0A0B0D"/><circle cx="51" cy="51" r="9" fill="#FF4757"/></svg>',
);

const jobs = [
  { svg: mark, size: 1024, out: 'src-tauri/icons/source-1024.png' },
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
