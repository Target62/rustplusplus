# Agent 09 — CSL Administrative Dashboard

## 2026-12-06 — T2.4 (P2)

### Tasks completed
1. **Auth** — device-flow sign-in (`POST /v1/auth/device` → user code shown, `verification_url` opened in a
   new tab (`noopener`, http(s) only) → poll `POST /v1/auth/device/token`), bearer access token in memory,
   refresh token in `sessionStorage`, single-flight refresh (`Session.refresh`) on 401 and proactively
   10 s before expiry, retry-once, sign-out (`POST /v1/auth/logout` best effort + local wipe), role gate
   (editor/admin; players get an "Access denied" page and the console never mounts; admin-only pages show
   "Admin role required" and never call admin-only APIs for editors). Base URL `VITE_API_BASE_URL`
   (default same origin), Vite `base: '/admin/'`, router basename `/admin`.
2. **Highlights queue** (`/`) — table/grid toggle, filters (tournament, match, team, player name/SteamID,
   kind, min score, review status tabs, verified, date range), sort (newest/oldest/score), all synced to
   URL query params (`?status=pending&min_score=70&kind=clutch&sort=score&view=grid…`, defaults omitted,
   invalid values ignored), cursor pagination with infinite scroll (IntersectionObserver) + "Load more",
   score badge, kind chips, verified marker, status, assignee, quick review buttons, keyboard shortcuts
   `j/k` (or arrows), `Enter`, `a` approve, `r` reject, `e` needs-edit, `/` focus player search, `?` help.
3. **Clip detail** (`/clips/:id`) — `<video>` from the presigned download URL (cached until 30 s before
   `expires_at`, refreshed by a timer 45 s before expiry, refreshed + resume position on `<video>` error),
   metadata (match context, kinds, score, verified, source, video/audio tracks, size, sha256), review
   actions with note (`a/r/e`, `d` download, `Esc` back), admin assignment, original-quality download
   (always fetches a fresh presign), add-to-collection (existing or create-and-add).
4. **Collections** — list, create, ordered detail view, export CSV/JSON of clip ids, and CSV/JSON **with
   download links generated on demand** (4 concurrent presign requests, progress dialog, CSV formula
   injection neutralised). *Remove/reorder not available — backend gap below.*
5. **Storage analytics** (admin) — KPI tiles, daily-bytes column chart (inline SVG, continuous 30-day axis,
   binary-unit ticks, peak labelled directly, `<title>` per bar + visually hidden data table), by-status
   and top-uploaders horizontal bars with the values written at the bar end (no legends).
6. **Admin** — users & roles (editor/admin checkboxes, cannot remove own admin), game servers (register,
   rotate with confirm, deactivate with confirm; **secret dialog shown once, non-dismissible, copy button,
   "I have stored it" gate**), tournaments & matches browser (match → queue link).
7. **Quality** — loading (skeletons/spinners), empty and error (with retry) states on every view;
   keyboard operable, `aria-*`, focus trapped dialogs, skip link, reduced-motion; **axe-core WCAG 2.1 A/AA
   (incl. colour contrast) is clean on all 10 screens** (`pnpm a11y`); designed for ≥ 1280 px (min-width 1100).
8. **Visual self-review** — `pnpm screenshots` (Playwright, fixture mode, 1440×900, DSF 1) →
   `apps/admin/docs/screenshots/01…15-*.png`, all viewed and iterated (table density, filter grid, chart
   scale, score for manual clips, grid card a11y).
9. **Serving** — snippet below (compiled and exercised in a scratch crate: SPA deep links, assets, 404s).

### Files
`apps/admin/**` (new) and this report. Notable: `src/api/{contracts,decode,decoders,client,session,queries}.ts`,
`src/auth/*`, `src/features/{queue,clip,collections,storage,admin}/*`, `src/styles/tokens.css`,
`src/fixtures/*` (dev only), `scripts/{screenshots,a11y,check-no-fixtures}.mjs`.

### Commands (from `apps/admin`)
```
pnpm install
pnpm dev              # against a real backend: VITE_API_BASE_URL=http://localhost:8080 pnpm dev
pnpm dev:fixtures     # mock API adapter + "DEV FIXTURES" badge (refresh token `fixture-refresh-admin|editor|player`)
pnpm typecheck && pnpm lint && pnpm test && pnpm build
pnpm screenshots      # docs/screenshots/*.png
pnpm a11y             # axe-core on every screen (fixture mode)
```

### Test / build results
```
pnpm typecheck   tsc -b --noEmit                 clean (strict, noUncheckedIndexedAccess, no `any`)
pnpm lint        eslint (strictTypeChecked + jsx-a11y + react-hooks) + prettier --check   clean
pnpm test        Test Files 9 passed | Tests 85 passed
pnpm build       tsc -b && vite build && check-no-fixtures   ✓ dist/ is clean (9 fixture markers checked)
pnpm a11y        0 violations on 10 screens
bundle           index.js 396.6 kB (121.8 kB gzip) · index.css 23.5 kB (6.1 kB gzip)
                 fonts (Inter latin + latin-ext, JetBrains Mono latin; OFL, bundled) 174 kB; dist/ total ≈ 600 kB
```
Tests: contracts (every golden JSON from `tests/integration/fixtures/contracts/{api,clip,highlight}` + the
AGENT-08 admin examples are accepted by the decoders; negative cases), API client (error mapping for
400/403/404/409/413/429+Retry-After/502/HTML error pages/network/decode, bearer, **refresh single-flight
with 6 concurrent requests → 1 refresh, rotated refresh token stored, no retry loop, rejected refresh →
signed out, transient refresh failure keeps the token, access token never written to storage**), device
flow (interval, `slow_down` adoption, Retry-After, 60 s cap, network backoff/give-up, denied/expired/
deadline/abort, hostile `verification_url`), filters↔URL (round trip, invalid values, API mapping,
component test: URL → controls → API query and back, debounce, clear, empty and error states), keyboard
shortcuts (pure mapping + component: j/k/a/r/e hit the right clip, ignored while typing or with a dialog
open, failure reporting), role gating (signed-out, player, editor, admin, admin-only pages), CSV/JSON
export, chart helpers.

No fixture strings in production: the mock adapter is behind the build-time constant `__FIXTURES__`
(Vite `define`, true only for `--mode fixtures`), the dynamic import is dead-code-eliminated, and
`scripts/check-no-fixtures.mjs` (part of `pnpm build`) fails if any marker string appears in `dist/`.
(Checked the checker: a `--mode fixtures` build does trip it.) MSW was not used (a service worker file
would have to ship in `public/`); a `fetch` adapter is injected into `ApiClient` instead.

### Decisions
* **Token storage trade-off.** Access token: module memory only. Refresh token: `sessionStorage`
  (survives reload, dies with the tab, not shared across tabs). Alternative of memory-only refresh would
  force a Steam round-trip on every reload; `localStorage` would persist across browser restarts and tabs
  (bigger XSS window, and rotation races between tabs would trigger the backend's reuse detection and revoke
  the family). Residual risk: an XSS can read the refresh token. Mitigations: strict CSP meta (below),
  no `dangerouslySetInnerHTML` (ESLint-enforced), all dynamic text rendered via React, API-supplied URLs
  only opened if http(s), `referrer no-referrer`, `credentials: 'omit'`, backend rotates refresh tokens
  and revokes the family on reuse, 15 min access tokens. Known quirk: duplicating a tab copies
  `sessionStorage`; if both copies refresh, the second is rejected (reuse) and the user simply signs in again.
* **CSP** (meta, production build only; Vite dev needs inline HMR): `default-src 'none'; script-src 'self';
  style-src 'self'; style-src-attr 'unsafe-inline'; img-src 'self' data: https:; font-src 'self';
  connect-src 'self' <VITE_API_BASE_URL origin>; media-src 'self' https: blob:; base-uri 'none';
  form-action 'none'; object-src 'none'`. `media-src https:` because the R2 presigned host is deployment
  specific (tighten it to the bucket host in the header version). `frame-ancestors` cannot be set via meta:
  the backend already sends `X-Frame-Options: DENY`; the lead should also send the same CSP as a header
  with `frame-ancestors 'none'` on `/admin` responses.
* **Review of deep links**: no single-clip admin endpoint exists, so `/clips/:id` is fed from the queue
  cache (or collection detail); if opened directly it falls back to `GET /v1/clips/{id}` (editors may read
  it) and shows "Unknown" review status with an explanatory notice; the first review returns the full
  `AdminClipItem`. Nothing is faked.
* **Date range** is applied client-side to loaded pages (labelled in the UI: "N outside the date range
  hidden") because the backend has no date filter. UTC days, inclusive.
* **Manual clips** (`highlight.source.type = "manual"`) show "—" instead of the contract's `0.0` score.
* **Thumbnails**: none are available, so cards use an honest generated tile (primary kind glyph, score,
  duration). No hover preview (would need one audited presign per hover).
* **TypeScript pinned to 6.0.x**: `typescript-eslint` 8.74 refuses TS 7.0. TS 7 can be adopted once
  typescript-eslint supports it (`typescript` devDependency only).
* **Design tokens** live in `src/styles/tokens.css` (near-black surface ramp `--bg-0…4`, single ember
  accent `--accent #ff6a3d`, semantic status colours; every text pair ≥ 4.5:1, axe-verified). They were
  defined independently of `apps/desktop` (Agent 07, not merged): **unify the accent, surface ramp and
  status colours with the desktop design system later** — the file header says the same.
* Times are shown in **UTC** (staff work across NA/EU); full timestamp in the tooltip/detail.

### Serving under `/admin` (for the lead)
`tower-http` needs the extra `fs` feature in `services/api/Cargo.toml`
(`tower-http = { version = "0.6", features = ["trace","cors","limit","timeout","set-header","fs"] }`).
Compiled and verified against `apps/admin/dist` (axum 0.8.9 / tower-http 0.6.11): `/admin`, `/admin/`,
`/admin/clips/abc` → `index.html` (200, `no-cache`); `/admin/favicon.svg` → file; `/admin/assets/<hash>.js`
→ file with `immutable`; `/admin/assets/nope.js` → real 404; API routes untouched.
```rust
use axum::http::{HeaderValue, header};
use std::path::PathBuf;
use tower_http::{
    services::{ServeDir, ServeFile},
    set_header::SetResponseHeaderLayer,
};

/// Static admin SPA under `/admin` with SPA fallback. `dist` = `apps/admin/dist` (config: CSL_ADMIN_DIST).
fn admin_spa(dist: PathBuf) -> Router {
    let index = dist.join("index.html");
    // Hashed build artefacts: immutable, and a missing file is a real 404 (never index.html).
    let assets = Router::new()
        .fallback_service(ServeDir::new(dist.join("assets")))
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        ));
    // Everything else under /admin (favicon, deep links like /admin/clips/<id>) -> index.html.
    let shell = ServeDir::new(&dist).fallback(ServeFile::new(index));
    Router::new()
        .nest_service("/admin/assets", assets)
        .nest_service("/admin", shell)
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
}
// in `router(state)`: `let app = app.merge(admin_spa(cfg.admin_dist.clone()));` before the global
// layers (nosniff / X-Frame-Options / trace / timeout then apply to /admin too). Optionally add a
// header CSP identical to the meta one plus `frame-ancestors 'none'`.
```
Same-origin deployment needs no CORS and no `VITE_API_BASE_URL`. The device-flow `verification_url` is
built by the backend from its public base URL; it must be the externally reachable origin. If the SPA is
ever hosted on another origin, set `VITE_API_BASE_URL` at build time (the CSP `connect-src` follows it)
and add the SPA origin to `admin_origins` (CORS).

### Dependencies on other agents (backend gaps found — Agent 08 / lead)
Exact requests so the UI can drop its workarounds; none were faked in the UI.
1. **`GET /v1/admin/clips/{id}` → `AdminClipItem`** (editor). Needed for deep links/refresh of
   `/clips/:id` (currently review status/owner/assignee unknown unless opened from the queue).
2. **Date range on `GET /v1/admin/highlights`**: `created_from=<unix ms>` and `created_to=<unix ms>`
   (inclusive/exclusive, on `clips.created_at`). UI currently filters loaded pages client-side.
3. **Thumbnail/poster**: `AdminClipItem.thumbnail_url?: string` (short-lived presigned GET of a small JPEG,
   generated at upload completion) — enables thumbnails and hover preview without an audited download
   presign per row.
4. **Collections mutation**: `DELETE /v1/admin/collections/{id}/items/{clip_id}` (204),
   `PUT /v1/admin/collections/{id}/items` `{clip_ids:[uuid…]}` (reorder, 200 → `CollectionDetail`),
   `PATCH /v1/admin/collections/{id}` `{name?,description?}`, `DELETE /v1/admin/collections/{id}`.
   The UI offers only create / add / ordered view / export until these exist.
5. **Assignee display name**: `AdminClipItem.assigned_editor_name?: string` (and/or an editor-readable
   `GET /v1/admin/editors` → `[{user_id, display_name}]`). Editors cannot call the admin-only
   `/v1/admin/users`, so they see "Editor 0192abcd". Also useful: filter `assigned_to=me`.
6. Optional hardening: a `Content-Security-Policy` response header on `/admin/**` (see above) and
   `DeviceTokenResponse::SlowDown` (already noted by Agent 08; the client handles the current 429).

### Outstanding issues / notes
* The clip preview was only exercised against unreachable fixture URLs (no real R2 object in the sandbox);
  the expiry/error-refresh logic is unit-untested (browser media element) — verify against real R2 in
  integration.
* `DEV FIXTURES` screenshots contain generated names/dates; the dates are relative to "now" so a re-run
  changes them.
* Bundle has no code splitting (≈122 kB gzip, acceptable for an internal tool); route-level lazy loading
  is a trivial follow-up if it grows.
* Row quick-review buttons review without a note; notes are only available in the clip view.

### Recommended next steps
Wire `admin_spa` into the backend and add the header CSP; resolve backend gaps 1–5; an end-to-end Playwright
run against the real API + Postgres + MinIO/R2 (device flow with the Steam mock) in CI; unify tokens with
`apps/desktop`; adopt TypeScript 7 when typescript-eslint supports it.

## 2026-12-06 — T2.4b admin console round 2 (F-09a/b/c, ADR-0011 mirror)

### Tasks completed
1. **Contract mirror (ADR-0011)**: `auth/deviceFlow.ts` adopts `200 {status:"slow_down", interval_s}` (never shortens, legacy 429 kept); `region`/`teamFormat` decoders map unknown strings to `other`; `HighlightKind` `unknown` (unknown tags degrade to `{type:"unknown"}`, rendered "Highlight", not offered as a filter); `ApiErrorCode` union incl. `duplicate_clip` + `unknown` fallback (`apiErrorCode()`, `ApiRequestError.errorCode`), `ClipConflict`; `LiveTeam.alive?` mirrored + tolerant decoder; `AdminClipItem.thumbnail_url?` / `assigned_editor_name?`; `UpdateCollectionRequest`, `ReorderCollectionRequest`. Golden fixtures re-copied from `tests/integration/fixtures/contracts/{api,clip,highlight}` (excluded from prettier; they are generated).
2. **F-09b brand unification**: `styles/tokens.css` now carries the desktop palette (bg-0/1, surface-1..4, line-1..3, text-1..3, CSL Volt `#CBF23D` + volt-text/ink, rec/success/warn/info), radii (4/6/10/14/18), shadows and font families (Inter Variable UI, Barlow Condensed display via copied woff2 + OFL licence in `src/assets/fonts`, desktop system mono stack; the JetBrains Mono dependency was removed). All CSS variables were renamed to the desktop names and hard-coded oranges removed. Logo mark/wordmark copied (`components/Logo.tsx`, `src/assets/brand/mark.svg`, favicon). Notch motif: volt corner on the sign-in card, notched score badges, volt rail on the active nav item. The console keeps its own denser type scale/layout (documented in tokens.css). Selected rows use `--volt-faint` so `text-3` keeps >= 4.5:1.
3. **F-09c game-consistent fixtures**: `src/fixtures/rules.ts` (team size per format; no clutch / team wipe in 1v1; clutch opponents and multi-kill count <= team size; team wipe size == team size; titles derived from kinds; rounds <= rounds played). `fixtures/__tests__/consistency.test.ts` validates the whole generated world plus the validator itself.
4. **New backend endpoints** (feature-detected via `api/capabilities.ts`; a 405 or an unrouted 404 without the API's `not_found` body means "backend older than the console", a real `not_found` stays an error): `GET /v1/admin/clips/{id}` for deep links (falls back to `/v1/clips/{id}` plus an explanatory note); `created_from`/`created_to` Unix ms on the queue (client-side date filtering removed; the `to` day is made inclusive by sending next-day 00:00Z as the exclusive bound); thumbnails (grid, `<video poster>`, table hover preview = thumbnail image only, glyph-tile fallback on error/expiry); `assigned_editor_name` preferred over the admin user list; collections rename (PATCH), delete (DELETE + confirm), remove clip, reorder (PUT items) with drag handle and up/down buttons (keyboard alternative) + live-region announcement, optimistic update with rollback.
5. **ADR-0012**: Tournaments page carries a "Staff only" note for live scores/status.
6. Fixture adapter implements all new routes (slow_down as 200, created_from/to, clip by id, collection PATCH/DELETE/PUT/item DELETE).

### Files
`apps/admin/src/{api/{contracts,decoders,errors,queries,capabilities(new)}.ts, auth/deviceFlow.ts, components/{Logo(new),Shell,clipParts}.tsx, features/{collections/CollectionDetailPage,queue/*,clip/ClipDetailPage,admin/TournamentsPage,useAssigneeNames}, fixtures/{data,adapter,rules(new)}.ts, lib/{format,reorder(new)}.ts, styles/*.css, assets/**}`. New tests: `collections/__tests__/CollectionDetailPage`, `clip/__tests__/ClipDeepLink`, `queue/__tests__/QueueThumbs`, `fixtures/__tests__/consistency`; extended `contracts`, `filters`, `QueuePage`, `deviceFlow` tests. `scripts/{a11y,screenshots}.mjs` gained collection detail, clip deep link and hover preview; `docs/screenshots/*` regenerated (new 16, 17).

### Verification (apps/admin)
`pnpm typecheck` clean; `pnpm lint` clean; `pnpm test` 13 files / 118 tests passed; `pnpm build` ok (fixture-leak check clean); `pnpm a11y` 12 screens, 0 violations; `pnpm screenshots` reviewed visually.

### Outstanding / notes
* Written against the agreed spec; not run against agent 08b's real endpoints. The `PATCH` response is not decoded and the `PUT` response is ignored (the collection is refetched), so either `Collection` or `CollectionDetail` works.
* An older backend that ignores `created_from/created_to` would return unfiltered results silently (unknown query params are not an error); no client fallback by design.
* Thumbnail URLs are presigned and expire; the UI falls back to the glyph tile on load error but does not refetch the page automatically.
* The hover preview opens below the row; the last row near the viewport bottom may clip it.
