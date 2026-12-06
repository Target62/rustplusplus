/// <reference types="vitest/config" />
import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';

/**
 * Production-only strict CSP (meta tag). Dev/fixture modes skip it because Vite's dev server
 * injects inline scripts for HMR. `frame-ancestors` cannot be set via meta; the backend sends
 * `X-Frame-Options: DENY` (see docs/agents/AGENT-09-admin.md for the recommended header CSP).
 */
function cspPlugin(apiOrigin: string): Plugin {
  const connect = ["'self'", apiOrigin].filter(Boolean).join(' ');
  const csp = [
    "default-src 'none'",
    "script-src 'self'",
    "style-src 'self'",
    "style-src-attr 'unsafe-inline'",
    "img-src 'self' data: https:", // Steam avatar CDN
    "font-src 'self'",
    `connect-src ${connect}`,
    // Presigned R2 URLs live on a bucket/account host that is deployment specific.
    "media-src 'self' https: blob:",
    "base-uri 'none'",
    "form-action 'none'",
    "object-src 'none'",
  ].join('; ');
  return {
    name: 'csl-csp',
    apply: 'build',
    transformIndexHtml(html) {
      return html.replace(
        '<!--CSP-->',
        `<meta http-equiv="Content-Security-Policy" content="${csp}" />`,
      );
    },
  };
}

export default defineConfig(({ mode }) => {
  const apiOrigin = process.env.VITE_API_BASE_URL
    ? new URL(process.env.VITE_API_BASE_URL).origin
    : '';
  return {
    base: '/admin/',
    plugins: [react(), cspPlugin(apiOrigin)],
    define: {
      // Statically replaced: the fixture adapter is dead-code-eliminated from production builds.
      __FIXTURES__: JSON.stringify(mode === 'fixtures'),
    },
    build: { sourcemap: false, target: 'es2022' },
    server: { port: 5183, strictPort: true },
    test: {
      environment: 'jsdom',
      setupFiles: ['./vitest.setup.ts'],
      css: false,
      restoreMocks: true,
    },
  };
});
