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

## 2026-12-06 — T2.7a admin rebrand to CSL / 8v8.gg (docs/brand/CSL-BRAND.md)

Note: this worktree started at `82658e4`, before the brand import. I fast-forwarded it to
`claude/csl-capture-multi-agent-9c4sq9` (`b7f9914`) before starting, so the work sits on top of admin
round 2 and the brand commit.

### Tasks completed
1. **Shared token file: `apps/admin/src/styles/csl-tokens.css`.** Copy this file verbatim into
   `apps/desktop/src/styles/csl-tokens.css`. It holds only `:root` custom properties: no `url()`,
   no `@font-face`, no selectors, no layout. A test asserts this.
   * Layer 1 is the brief palette as `--csl-*`, with the brief's exact values (`#e01e2b` red,
     `#2058e0` blue, `#f5c832`/`#fcd34d` gold, surfaces `#07080b/#0a0d13/#0f1218/#12151c`, border
     `#232a34`, and the rest).
   * Layer 2 is semantic names: `--bg-0/1`, `--surface-1..4`, `--line-1..3`, `--text-1..3`,
     `--text-disabled`, `--accent*`, `--secondary*`, `--crown*`, `--danger/live/success/warn/info`
     (each with `-text`/`-soft`), `--focus`/`--focus-halo`, font families,
     `--display-weight(-heavy)`, radii (cards 8 px), shadows, `--ember`, motion (zeroed under
     `prefers-reduced-motion`).
   * Where a raw brand colour fails AA in a role, the semantic token uses a derived value, marked
     "derived" in the file.
   * The console-only layer is `tokens.css`: status aliases `--st-*`, a violet `--edit` for
     "needs edit", the denser type scale, spacing, sidebar width and banner height.
   * Every lime/Volt token, the notch motif, the Barlow font files and the lime fixture thumbnail
     colour are gone.
2. **Typography.** Inter Variable (`@fontsource-variable/inter`, already a dependency), Roboto
   Condensed 700/800 (`@fontsource/roboto-condensed`) and Kaushan Script
   (`@fontsource/kaushan-script`) are bundled. `src/styles/fonts.css` declares explicit woff2
   `@font-face` rules (latin + latin-ext, Kaushan latin only), so there are no network font
   requests and the CSP (`font-src 'self'`) is unchanged.
   * h1, `.display`, tile values and format names use Roboto Condensed 800, uppercase, 0.02em
     tracking.
   * Kaushan is used once, on the login screen ("Highlights").
   * Press Start 2P is not used. A test checks this.
3. **CSL art, copied by a build step (not committed twice).** `cslBrandAssets()` in
   `apps/admin/vite.config.ts` copies an allowlist (`BRAND_ASSETS`) from `assets/brand/csl/` into
   `apps/admin/public/brand/` (git-ignored) on every Vite dev start and build. That covers
   `pnpm dev`, `pnpm build`, `pnpm a11y` and `pnpm screenshots`. The files are served at
   `/admin/brand/…`. The step fails the build if a file is missing or over 400 KB.
   * Login: `league-background.webp` behind a two-way dark scrim (`--scrim-art`).
   * Format banners (`FormatBanner`): on the clip view, from the clip's own `match_context.format`;
     and on the queue when it is filtered to one match, if every loaded clip has the same known
     format. Each format has its own focal point so the painted title stays inside the strip. The
     format name ("2v2 Duos" plus "EU hub") is real text and the art is decorative (`alt=""`).
     `other` or mixed formats show no banner.
   * Operator art (`csl-operator.webp`) appears in every `EmptyState` without an explicit icon,
     over a static ember glow. The art is mostly dark semi-transparent pixels, so it needs the
     glow to stay visible.
   * Map art is not used. The contracts have no map field (F-19). A test asserts that no `maps/`
     file is in the copy list.
   * All `<img>` elements are `loading="lazy" decoding="async"` with intrinsic sizes. The login
     backdrop is eager because it is the hero, but uses `fetchpriority="low"`.
4. **TierBadge** (`src/components/brand/TierBadge.tsx`).
   * `LADDER_TIERS` covers Wood, Bronze, Silver, Gold, Diamond, Godly and Demonic.
   * The badge uses the CSL 128 px art. Diamond and Godly render as a text chip (F-20).
   * It renders nothing when the tier is null or undefined.
   * `parseLadderTier()` is lenient and never guesses (a number such as a score gives `null`).
   * **It is not used in production.** No admin endpoint or contract carries a tier, so no
     production path renders it and there is no fake data. The rank webps are still copied so the
     component works once data exists. Scores are never mapped to tiers.
5. **Terminology.**
   * "Login with Steam", "Open Steam login", "Login was denied…", "Log out".
   * Users page: "Last login".
   * Queue filter "Team" is now "Clan". Clip context "Teams" is now "Clans".
   * Region is now **hub** (`hubCode`/`hubLabel`: `NA`, `EU`, `Other`) on servers, tournaments,
     clip context and banners.
   * Empty-state copy is more confident ("Nothing to review. Yet.").
6. **Crown motif.** `Crown` is an original outlined crown SVG drawn here, not traced from
   8v8.gg. It sits above "CSL" in the wordmark and on the format banner label. `TopClipMark`
   (gold, `role="img"`, named "Top clip") marks top-band clips (score ≥ 80) in the queue table and
   on grid thumbnails.
7. **Look and feel.**
   * Red primary buttons use white ink. Hover is the darker `#c01820` with a red-hot glow, which
     keeps ≥ 4.5:1 contrast; pressed is `#8e1218`.
   * Cards have 8 px radii and a 1 px border, with a 35 % red ring on hover.
   * The active nav item has a red rail. Live status is red. The storage chart accent is red.
   * Clutch chips use blue.
   * Focus is a solid red-hot 2 px ring (≥ 3:1 on every surface) plus the brief's 45 % red halo.
   * The mark and favicon are a red hard-edged badge with a white "C" and dot.

### Files
* New: `apps/admin/src/styles/{csl-tokens.css,fonts.css,__tests__/tokens.test.ts}`,
  `apps/admin/src/components/brand/{assets.ts,Crown.tsx,FormatBanner.tsx,TierBadge.tsx,__tests__/brand.test.tsx}`,
  `apps/admin/docs/screenshots/18-queue-match-banner.png`.
* Modified: `apps/admin/{vite.config.ts,package.json,pnpm-lock.yaml,index.html,.gitignore,.prettierignore,public/favicon.svg}`,
  `src/{main.tsx,styles/{tokens,base,components,pages}.css,assets/brand/mark.svg,components/{Logo,Shell,ui,clipParts}.tsx,lib/format.ts,fixtures/data.ts}`,
  `src/auth/{SignInPage,RoleGate}.tsx`,
  `src/features/{queue/{QueuePage,FilterBar}.tsx,clip/ClipDetailPage.tsx,admin/{TournamentsPage,ServersPage,UsersPage}.tsx}`,
  tests (`signIn`, `roleGate`, `QueuePage`), `scripts/{a11y,screenshots}.mjs`, and all of
  `docs/screenshots/*`.
* Deleted: `src/assets/fonts/` (Barlow Condensed woff2 files and their licence).
* Commits: `26a1aa6` tokens/fonts/theme, `4b51327` art copy step and brand components, `e52a6f7`
  views and terminology, `e8290ff` screenshots.

### WCAG AA contrast (computed from the token files; also asserted in `tokens.test.ts`)
Text tokens against every surface. `sel-row` is `--accent-faint` over surface-1 and `accent-soft`
is `--accent-soft` over surface-1, the tinted backgrounds that text sits on.

| Token | Value | bg-0 | bg-1 | surface-1 | surface-2 | surface-3 | surface-4 | sel-row | accent-soft | min |
|---|---|---|---|---|---|---|---|---|---|---|
| `--text-1` | #f3f4f6 | 18.20 | 17.67 | 17.04 | 16.60 | 15.51 | 14.15 | 16.34 | 15.62 | 14.15 |
| `--text-2` | #9ca3af | 7.89 | 7.66 | 7.39 | 7.19 | 6.72 | 6.13 | 7.08 | 6.77 | 6.13 |
| `--text-3` | #8b93a1 | 6.47 | 6.28 | 6.06 | 5.90 | 5.52 | 5.03 | 5.81 | 5.56 | 5.03 |
| `--accent-text` | #ff5964 | 6.55 | 6.36 | 6.13 | 5.97 | 5.58 | 5.09 | 5.88 | 5.62 | 5.09 |
| `--secondary-text` / `--info-text` | #6f9bff | 7.45 | 7.23 | 6.97 | 6.79 | 6.35 | 5.79 | 6.69 | 6.39 | 5.79 |
| `--success-text` | #37d05a | 9.85 | 9.57 | 9.23 | 8.99 | 8.40 | 7.66 | 8.85 | 8.46 | 7.66 |
| `--warn-text` | #e8b23c | 10.36 | 10.06 | 9.70 | 9.45 | 8.83 | 8.06 | 9.30 | 8.89 | 8.06 |
| `--edit` (needs edit) | #b79cff | 8.79 | 8.53 | 8.23 | 8.01 | 7.49 | 6.83 | 7.89 | 7.54 | 6.83 |
| `--focus` (non-text, needs 3:1) | #ff2b3a | 5.40 | 5.24 | 5.05 | 4.92 | 4.60 | 4.20 | 4.85 | 4.63 | 4.20 |
| `--csl-text-3` (brief value; used only as `--text-disabled`) | #6b7280 | 4.14 | 4.02 | 3.88 | 3.78 | 3.53 | 3.22 | 3.72 | 3.56 | 3.22 |

Ink on filled colours:

| Pair | Ratio |
|---|---|
| white `--accent-ink` on `--accent` #e01e2b | 4.78 |
| white on hover #c01820 | 6.19 |
| white on pressed #8e1218 | 9.33 |
| white `--secondary-ink` on #2058e0 | 5.94 |
| `--crown-ink` on gold | 12.58 |

The brand values that fail AA in some roles:
* The brief's text-3 `#6b7280` fails everywhere, including bg-0/bg-1 (4.14 / 4.02), despite §1's
  note.
* Raw red `#e01e2b` used as text is 3.92 on surface-1.
* Raw blue used as text is 3.15.
* `#f3f4f6` on red is 4.35.
* White on `--csl-red-hot` is 3.71, so red-hot is used only for glow and focus, never behind
  text.

### Verification (apps/admin)
```
pnpm install    Done in 630ms using pnpm v10.28.0
pnpm typecheck  tsc -b --noEmit (clean)
pnpm lint       eslint . && prettier --check . -> All matched files use Prettier code style!
pnpm test       Test Files  15 passed (15) / Tests  181 passed (181)   (was 13 / 118)
pnpm build      ✓ built; check-no-fixtures: dist/ is clean (9 markers checked)
pnpm a11y       13 screens, 0 violations each:
                signin, denied, queue-table, queue-grid, queue-empty, queue-match-banner (new),
                collections, collection-detail, clip-deep-link, storage, users, servers, tournaments
pnpm screenshots 18 captured into apps/admin/docs/screenshots/ (reviewed visually)
```
* New tests:
  * `styles/__tests__/tokens.test.ts` (39): brief palette values, semantic mapping, type roles,
    file portability, card radius, AA for 16 text tokens on 8 backgrounds, ink on accents, focus
    ≥ 3:1, every `var(--x)` in `src` defined, no Volt/lime/notch/Barlow/Press Start, fonts only
    from `@fontsource`.
  * `components/brand/__tests__/brand.test.tsx` (20): tiers, Diamond/Godly chips, null renders
    nothing, `parseLadderTier`, the four banners, `other` renders nothing, `commonFormat`, crown
    accessibility, the asset allowlist covers every referenced image, each source exists and is
    ≤ 400 KB, no map art.
  * `QueuePage.test.tsx` (+4): banner only when scoped to a match, no banner when unscoped, crown
    "Top clip" with no tier, operator art in the empty state.
* Dist output: CSS 32.4 kB (7.8 kB gzip). JS 409.9 kB (125.3 kB gzip). Font woff2 files are
  14–85 kB each and load per unicode-range. Brand art is copied to `dist/brand/` (1.6 MB
  across 11 files, each ≤ 367 KB, loaded only when shown).

### Outstanding issues / notes
* **Copy step depends on the repo layout.** The build reads `../../assets/brand/csl`. CI builds
  `apps/admin` inside the full checkout, so this works. A build from an isolated `apps/admin`
  copy now fails with a clear error instead of shipping broken images.
* The banner art has the format title painted in. Our text label repeats the format so it is
  accessible; the banner is decorative. On very wide viewports (> 1700 px) the strip crops more of
  the art.
* "Team wipe" is still the label for the `team_wipe` highlight kind (contract name and gameplay
  term). The brief allows "team" only in "red/blue team". The lead should decide whether to rename
  it (for example "Clan wipe"). I did not change it on my own.
* "Game servers" and "Tournaments" nav labels are unchanged. They are infrastructure and backend
  entity names, not match synonyms.
* `TierBadge` has no production consumer (no data source). The five rank webps (about 41 KB) are
  shipped so it works once data lands.
* Focus ring: the brief asks for red "at 45 %". On its own that ring is only about 1.8:1, which
  fails WCAG 1.4.11. I kept the 45 % as an outer halo and made the 2 px inner ring solid red-hot.

### Dependencies on other agents
* **Agent 07 (desktop, T2.7b):**
  * Copy `apps/admin/src/styles/csl-tokens.css` verbatim into the desktop.
  * Rename the desktop's `--volt*` to `--accent*` and `--rec*` to `--danger*`/`--live*`.
  * Map the desktop radii: the shared file uses `--r-xs..xl` = 3/4/6/8/8.
  * Add your own `fonts.css` with the same three `@fontsource` packages.
  * The TierBadge, FormatBanner and Crown components can be copied as they are; only the
    `brandAsset()` base path needs adjusting.
  * Desktop `tokens.test.ts` should adopt the derived `--text-3 #8b93a1` rule.
* **Agent 01 (contracts):** F-19 `map: Option<String>` on MatchStarted / MatchContext / LiveMatch.
  The admin will then show map art only when `map` is present.
* **CSL / Agent 08:** a ladder tier source (the `CslDirectory` adapter, surfaced on `Me` /
  `AdminUser` / `AdminClipItem` owner as an optional `tier`) before TierBadge can be used.
  F-20: Diamond and Godly badge art.
* **Lead:** correct brief §1 (text-3 `#6b7280` is not ≥ 4.5:1 on bg-0/bg-1), decide on "Team
  wipe", and record the shared-token path in DESIGN docs/TASKS.

### Recommended next steps
1. T2.7b: the desktop adopts `csl-tokens.css`.
2. Add a token-file equality check in CI (admin vs desktop `csl-tokens.css`) once both copies
   exist.
3. Wire TierBadge once a tier field lands, and map art after F-19.
4. Optionally add a dev-only (fixture-gated) brand gallery screen so TierBadge can be
   screenshotted without real data.

## 2026-12-07 — T2.12 admin items (F-40, M-4), done by Agent 07

The lead assigned this to Agent 07 as part of T2.12. Full details are in AGENT-07-desktop-ui.md
(2026-12-07).

Commits:
- e7a606d `admin: decode sha256_verification and quarantined_at; sync golden fixtures with a drift check (F-40, M-4)`
- 57ea16a `admin: show content-hash verification and handle quarantined clips (F-40)`

### Tasks completed

- **Contracts.**
  - `src/api/contracts.ts` adds `SHA256_VERIFICATIONS`, the type
    `Sha256Verification = 'pending'|'verified'|'mismatch'|'error'|'unknown'` and
    `sha256Verification()`. Any value it does not know maps to `unknown` (ADR-0011).
  - `AdminClipItem` gains `sha256_verification?` and `quarantined_at?`.
  - `decoders.ts` adds `decodeSha256Verification`, and `decodeAdminClipItem` reads both fields as
    optional.
- **Golden fixtures and drift check (M-4).**
  - `src/api/__fixtures__/contracts` is now a full copy of `tests/integration/fixtures/contracts`
    except `desktop/` (204 files). It adds the T2.9 items and the realtime, recorder, settings,
    telemetry and time sets.
  - `pnpm fixtures:sync` (`scripts/sync-contract-fixtures.mjs`) copies the files and removes
    stale ones.
  - `src/api/__tests__/fixturesSync.test.ts` fails on any golden file that is missing, any stale
    copy, or any copy that is not byte-identical. I checked this by editing one copy and adding an
    extra file: two tests failed, and a sync fixed both.
- **Badges.**
  - `IntegrityBadge` (`components/ui.tsx`) shows:
    - verified: a check mark and "Hash verified";
    - pending, error, unknown or a missing field: "Hash unverified" (on the detail page it adds
      "(check pending)", "(check failed)" or "(unknown state)");
    - mismatch: "Quarantined", in the danger colour.
  - It is distinct from the telemetry `VerifiedBadge`, which uses a shield.
  - Placement:
    - queue table: Status column;
    - grid: its own line under the kind chips, so the card footer does not overflow;
    - clip detail: the header and a new Media "Integrity" row. The SHA-256 row is labelled
      "SHA-256 (declared)" until the clip is verified, because API.md says sha256 is not proof
      before that.
- **Quarantine.**
  - A quarantined clip's detail page shows:
    - a danger notice with the quarantine date;
    - a "File removed" panel, and no presign request is made;
    - a disabled Download button (the `d` shortcut shows the message instead);
    - Review, assignment and collections closed (the API refuses them too).
  - `ApiRequestError` gains `reason` and `isQuarantined`. `describeError` turns a 409
    `reason: quarantined` into a clear message. This covers download and the video presign; review
    goes through the same path.
- **No filter.** API.md lists no `sha256_verification` query parameter on
  `/v1/admin/highlights`, so the console has no filter for it.
- **Dev fixtures.** Queue clips get `verified`, `pending` or `error`. One quarantined clip lives in
  `world.quarantined`: it is not in the queue or storage stats, is reachable via
  `/v1/admin/clips/{id}`, and returns 409 on download, review or assign. Adding it to a collection
  returns 404.
- **Screenshots.**
  - Regenerated where the badge appears: 04, 05, 06, 08, 16, 17 and 18.
  - New: `19-clip-quarantined`.
  - The other shots were reverted because they did not change.
  - The axe suite gains the page `clip-quarantined`.

### Tests performed + results

```
(cd apps/admin && pnpm install && pnpm typecheck && pnpm lint && pnpm test && pnpm build) + pnpm a11y
  All matched files use Prettier code style!
  Test Files  17 passed (17)
       Tests  197 passed (197)
  check-no-fixtures: dist/ is clean (9 markers checked)
  a11y: 14 pages, 0 violations each (clip-quarantined: 0 violations, 26 rules passed)
```

New tests:
- `fixturesSync.test.ts` (4 tests).
- `ClipIntegrity.test.tsx` (7 tests): the badge states, verified, older backend, quarantined
  (no download or review calls), the 409 download message, and `describeError`.
- `QueuePage.test.tsx`: 2 tests for the table and grid badges.
- `contracts.test.ts`: the golden admin items and every verification state, plus older items
  without the fields.
- `consistency.test.ts`: 2 tests for the fixture world.

### Dependencies on other agents

- **Agent 08:** if a queue filter for verification state is wanted, add a `sha256_verification=`
  parameter to `/v1/admin/highlights` and document it in API.md. The console can then add a
  filter.
- **Lead / CI:** `pnpm fixtures:sync` has to run whenever golden fixtures change (the drift test
  enforces this).

## 2026-12-07 — T2.19 (F-57, storage SHA-256 backlog, queue filter, SEC-201, SEC-215)

### Tasks completed
- **F-57 engine health** (`/telemetry`, admin-only, nav "Engine health"): per-server counters + totals incl. `ignored_stale`, `ignored_clock`, `max_event_age_ms`; stale/clock > 0 flagged and a warning shown. API `404 not_found` shows "Highlight engine not attached" (not an error); unrouted 404/405 and other failures stay errors. TS types + strict decoder (`decodeTelemetryStats`; counters default to 0 like serde, wrong types throw).
- **Storage**: "Hash checks pending" tile from `sha256_pending` / `sha256_oldest_pending_at`; warning style + alert when oldest pending is more than 1 h old (`lib/age.ts`, uses fetch time so render stays pure).
- **Queue filter**: "File hash" select, URL param `integrity`, sent to the API as `sha256_verification` (pending, verified, mismatch, error). `unknown` is deliberately not offered (serde `other` placeholder, never a server state).
- **SEC-201**: clip detail audio table gets a Sources column and a "May contain voice/mic" badge for voice/microphone tracks and for mixes whose `sources` is absent/null or includes voice/microphone (`lib/audio.ts`).
- **SEC-215** (coordinator extra): `vite.config.ts` brand copy now mirrors desktop 2a74054 (`readBrandArt`, `isWebp`): refuses symlinks, paths escaping `assets/brand/csl`, non-WebP, oversized; writes the exact checked bytes. Tests in `components/brand/__tests__/brandCopy.test.ts`.
- `pnpm fixtures:sync`: ran, 206 files, no drift. csl-contracts has no golden fixtures for `TelemetryEngineStats` / new storage fields, so shapes are pinned in `api/__tests__/telemetryStats.test.ts`.
- Dev-fixture adapter (`src/fixtures`) serves the new endpoint/fields/filter; `scripts/a11y.mjs` covers `/telemetry`.

### Files
Created: `src/features/admin/TelemetryPage.tsx`, `src/lib/{age,audio}.ts`, tests `api/__tests__/telemetryStats.test.ts`, `features/admin/__tests__/TelemetryPage.test.tsx`, `features/storage/__tests__/StoragePage.test.tsx`, `features/clip/__tests__/ClipAudioSources.test.tsx`, `lib/__tests__/audio.test.ts`, `components/brand/__tests__/brandCopy.test.ts`.
Modified: `vite.config.ts`, `App.tsx`, `Shell.tsx`, `api/{contracts,decoders,queries}.ts`, `components/ui.tsx`, `features/clip/ClipDetailPage.tsx`, `features/storage/StoragePage.tsx`, `features/queue/{filters.ts,FilterBar.tsx}`, `fixtures/{adapter,data}.ts`, `styles/pages.css`, `scripts/a11y.mjs`, role-gate/queue/filter tests.

### Tests
```
pnpm typecheck: clean; pnpm lint (eslint + prettier --check): clean
pnpm test: Test Files 23 passed (23), Tests 229 passed (229)
pnpm build: built; check-no-fixtures: dist/ is clean (9 markers checked)
pnpm a11y: 0 violations on all 15 routes incl. telemetry, storage, clip-deep-link
```

### Outstanding issues
- Older backend (unrouted 404) on `/telemetry` shows the generic error text, not the "backend too old" message.
- Engine counters are process-local (F-08d): with several API instances the page shows only the instance that answered.

### Dependencies on other agents
- Agent 01: golden fixtures for `TelemetryEngineStats` and the new `StorageAnalytics` fields, then `pnpm fixtures:sync`.
- Agent 08: confirm `sha256_verification` filter values match (pending, verified, mismatch, error).

### Recommended next steps
Alert on `ignored_stale` growth server-side; poll/auto-refresh the engine page if staff want live counters.

## 2026-12-07 — T2.25 (F-62): expired_matches and engine state on the telemetry page

### Tasks completed
1. `TelemetryEngineStats` TS mirror gains optional `expired_matches` and `state` (new `EngineStateSummary`); `decodeTelemetryStats` decodes both (`opt(num)`; state members default to 0 like serde; wrong types throw). Absent fields stay absent and are not shown.
2. `TelemetryPage`: warning box when `expired_matches > 0` (matches closed after 6 hours without events; the game-server plugin stopped sending before the match ended); a calm line when 0; an "Engine state" list when `state` is present.
3. csl-contracts fixtures have no golden file for `TelemetryEngineStats`, so `pnpm fixtures:sync` was not needed and there is no drift.
4. Tests: decoder (present, absent, members missing, wrong types) and page (older server, warning, zero, state).

### Files
Modified: `apps/admin/src/api/{contracts,decoders}.ts`, `src/features/admin/TelemetryPage.tsx`, `src/styles/pages.css`, `src/api/__tests__/telemetryStats.test.ts`, `src/features/admin/__tests__/TelemetryPage.test.tsx`.

### Tests
typecheck, lint, prettier --check clean; `Test Files 23 passed (23), Tests 242 passed (242)`; build ok (check-no-fixtures clean); a11y 0 violations on all routes. node_modules and dist removed.

### Outstanding issues
Dev fixture adapter (`buildTelemetryStats`) does not emit the new fields, so fixture mode shows the older-server view.

### Dependencies on other agents
None. Agent 01 could add a golden fixture for `TelemetryEngineStats` for drift protection.

### Recommended next steps
Per-server state breakdown if the backend adds it.

## 2026-12-07 — T2.31 (SEC-310): brand-art destination symlink, telemetry fixture fields

### Tasks completed
1. SEC-310: new exported `writeBrandArt(dest, bytes)` in `apps/admin/vite.config.ts`. It `lstat`s the destination; anything that exists (symlink, dangling link, directory, file) is removed with `rmSync`, then the bytes are written with flag `wx` (exclusive create, so a link planted in between is refused rather than followed). The plugin now uses it instead of `writeFileSync`.
2. Tests (`brandCopy.test.ts`, new describe "brand copy destination (SEC-310)"): a symlink destination is replaced and the link target stays untouched; dangling symlink and directory destinations are replaced; a regular file is overwritten.
3. Dev fixture `buildTelemetryStats` now emits `expired_matches` and `state`, so fixture mode no longer looks like an older server. It lives in `src/fixtures/data.ts` only; `check-no-fixtures` passes.

### Files
Modified: `apps/admin/vite.config.ts`, `apps/admin/src/fixtures/data.ts`, `apps/admin/src/components/brand/__tests__/brandCopy.test.ts`, `docs/agents/AGENT-09-admin.md`.

### Tests
typecheck, lint (eslint + prettier) clean; `Test Files 23 passed (23), Tests 244 passed (244)`; build ok, `check-no-fixtures: dist/ is clean (9 markers checked)`; a11y 0 violations on all 15 routes. node_modules and dist removed.

### Outstanding issues
None. Closes T2.25 outstanding issue (fixture lacked the new fields).

### Dependencies on other agents
Agent 07: `apps/desktop/vite.config.ts:91` has the same SEC-310 pattern and needs the same fix.

### Recommended next steps
Mark SEC-310 fixed for admin in the next review pass.

## 2026-12-07 — T2.37 (SEC-305): server file audio check in the admin dashboard

### Tasks completed
1. Contracts and decoders: `FileAudioCheck`, `FileAudioCheckOutcome` (`checked | beyond_scan_limit | no_moov | truncated | malformed | unknown`) and `AdminClipItem.file_audio_check?` in `contracts.ts`. `decodeFileAudioCheck` maps an unknown or absent outcome to `unknown` (never throws on a string), absent `contains_private_audio` to `null`, `declared_understates` to `false`, `unrecognised_tracks` to `0`. A wrong type still throws.
2. `pnpm fixtures:sync` copied the 13 new golden fixtures; the drift test and the golden decoder sweep pass (`admin_clip_item_*` prefix covers the understated item).
3. Clip detail: new "Audio check" section with "Declared: game only / may contain voice" and "Found in file: game only / voice or mic / unrecognised track(s) / couldn't check (reason)", a plain-English sentence per outcome, and a calm warning badge "File has voice audio the app didn't declare" (icon plus text) when `declared_understates`. Field absent shows "Not checked yet". Declared is derived as the effective flag unless `declared_understates` (effective = declared OR found).
4. Queue (table and grid): compact "Undeclared voice" badge when `declared_understates`; the existing `VoiceBadge` still follows the effective flag, `lib/audio.ts` untouched. Badge reuses the `.voice-badge` warn tokens.
5. Dev fixtures (`src/fixtures/data.ts`, gated out of release) now include an understated, an unreadable and clean checks so the a11y run covers the UI.

### Files
Created: `apps/admin/src/lib/fileAudio.ts`, `src/api/__tests__/fileAudioCheck.test.ts`, `src/features/clip/__tests__/ClipAudioCheck.test.tsx`, `src/features/queue/__tests__/QueueAudioCheck.test.tsx`, 13 synced fixtures under `src/api/__fixtures__/contracts/`. Modified: `src/api/contracts.ts`, `src/api/decoders.ts`, `src/components/ui.tsx`, `src/features/clip/ClipDetailPage.tsx`, `src/features/queue/QueuePage.tsx`, `src/fixtures/data.ts`.

### Tests
typecheck and lint (eslint + prettier) clean; `Test Files  26 passed (26)`, `Tests  272 passed (272)`; build ok, `check-no-fixtures: dist/ is clean (9 markers checked)`; a11y: 15 routes, 0 violations each.

### Outstanding issues
None. Until T2.35 lands the backend, the field is absent and the UI shows "Not checked yet".

### Dependencies on other agents
Agent 08 (T2.35): emit `file_audio_check` per the contract.

### Recommended next steps
Optional queue filter for `declared_understates` once the backend exposes a query parameter (not in API.md today).

## 2026-12-07 T2.43: review findings R-02, R-06, R-09

**Tasks completed**
* R-02: the clip detail section is now "Track labels in file" with the note "These are the labels stored in the file. They help spot mistakes, but a modified file can carry wrong labels." Row "Found in file" is now "Labels in file"; values are "game-only labels", "voice or mic labels", "unrecognised label(s)", "labels unreadable (reason)". New queue chip "Labels unreadable" (table and grid) for clips whose check outcome is present and not `checked` while the declared flag is clean; text plus icon, not colour alone. "Undeclared voice" is unchanged.
* R-06: plain-English text updated for every outcome: `beyond_scan_limit` (track metadata over 16 MiB or no stated length), `no_moov` (no top-level track metadata), `truncated` (file ends part-way through a section), `malformed` (invalid or unusual structure: no tracks, no video track, repeated section), `unknown`.
* R-09: absent check shows "Not checked" with the note "Uploaded before this check existed or not yet verified; an operator can recheck older clips." (no promise it will happen). Decoder unchanged.

**Files modified** (all under apps/admin/src): lib/fileAudio.ts (labelsUnreadable, NOT_CHECKED_NOTE, new strings), components/ui.tsx (LabelsUnreadableBadge), features/queue/QueuePage.tsx, features/clip/ClipDetailPage.tsx, features/clip/__tests__/ClipAudioCheck.test.tsx, features/queue/__tests__/QueueAudioCheck.test.tsx.

**Tests**: typecheck clean; lint clean (eslint + prettier); `Test Files 26 passed (26), Tests 280 passed (280)`; build ok, `check-no-fixtures: dist/ is clean`; a11y 0 violations on all pages. New tests cover every changed string, all five outcomes, the chip in table and grid, and chip absence (declared private, checked, no check).

**Outstanding issues**: none. **Dependencies on other agents**: none (ADR-0013 threat-model sentence remains with lead/Agent 01 per the review). **Next steps**: none.

## 2026-12-07 T2.50: cross-tab refresh coordination (F-70)

**Tasks completed** (ADR-0017 Agent 09 checklist, RC-10, D17-09)
* Single flight across tabs: `Session.refresh` takes a Web Lock named `csl-admin-refresh:<sha256hex(refresh token)>`; after acquiring it re-reads the held token and does not refresh if a broadcast pair already replaced it. Within a tab one in-flight promise is kept. A tab that waited pauses `handoverWaitMs` (250 ms) and drains pending adoptions before deciding; the refreshing tab keeps the lock `handoverHoldMs` (500 ms) after broadcasting so a tab that asks right afterwards queues and sees the message.
* Hand-over: `BroadcastChannel('csl-admin-auth')` message `{ key: sha256hex(old token), pair }`; the old token is never sent. A tab adopts only if `key` equals the SHA-256 of the token it currently holds and the pair decodes; messages are applied in order, none dropped.
* 10 s client timeout per refresh attempt (code `timeout`, kind `network`); 408 and timeout render "Connection problem, retrying later." and keep the session and token. The ADR retry rule (same token, 10 s per attempt, 30 s total, backoff 1/2/4 s; set: network, timeout, 408, 429, 5xx) is behind `ApiClientOptions.retryRefreshWithSameToken`, default OFF, with a comment linking ADR-0017. Turn it on only after the server window (`CSL_REFRESH_GRACE_S` > 0) is deployed.
* Fallback: if Web Locks, BroadcastChannel or `crypto.subtle` is missing, `browserCoordination()` returns `{}` and only in-tab single flight applies (a duplicated tab behaves as before). Locks are never enabled without a channel.

**Files created**: apps/admin/src/api/refreshCoordination.ts, apps/admin/src/api/__tests__/crossTabRefresh.test.ts.
**Files modified**: apps/admin/src/api/session.ts, client.ts, errors.ts, apps/admin/src/main.tsx (wires `browserCoordination()`).

**Tests**: typecheck clean; lint clean (eslint + prettier); `Test Files  27 passed (27)`, `Tests  291 passed (291)`; build ok, `check-no-fixtures: dist/ is clean (9 markers checked)`; a11y 0 violations on all pages. New tests (fake locks, channel, fetch): two tabs same token => 1 network refresh and both hold the new pair; in-tab single flight; broadcast has the hash and never the old token; foreign-key tab ignores it; malformed/foreign messages ignored; pair replaced before lock => no refresh; no-locks fallback; 408 flag off (no retry, token kept) and on (same token retried); 30 s budget; hung refresh times out at 10 s; no `any` in touched sources.

**Outstanding issues**: handover relies on timing margins (250 ms wait, 500 ms hold); a message delayed beyond both would still cause reuse, which is no worse than before. Real-browser two-tab behaviour was not exercised (jsdom only, fakes).
**Dependencies on other agents**: none. Agent 07 / lead: flag `retryRefreshWithSameToken` should be switched on when the ADR-0017 server window ships.
**Next steps**: manual two-tab check in a real browser against a staging API; enable the retry flag with the server window.

## 2026-12-07 T2.53: monitoring credentials page (F-71, ADR-0016)

**Tasks completed** (ADR-0016 Agent 09 checklist; backend is T2.46)
* Types and decoders (`MonitoringCredentialSummary`, `MonitoringCredentialCreateRequest`, `MonitoringCredentialCreated`, status union) in `api/contracts.ts` and `api/decoders.ts`. An unknown status decodes as `unknown` and never throws; a non-string status still does. `created_by: null`, absent `last_used_*` and `revoked_at` are accepted. `ApiRequestError.field` added to read the `field` of a 400 `validation_failed`.
* The `api/monitoring_*` golden fixtures (already synced) are now validated by the decoder test (summary, created, all four statuses); the byte-for-byte sync test already covered them. There was no separate "not mirrored" list in the tests, so this is the first time they are decoded.
* New admin-only page `/monitoring` ("Monitoring" in the Administration nav; `RequireAdmin`, hidden for editors, no request made for them). Newest first (server order). Columns: name, status badge (Active/Expired/Revoked/Unknown), created time and creator ("by a deleted account" when `created_by` is null), expires with "in N days" and a warning "in N days: rotate soon" when an active credential has fewer than 14 days left, last used (relative time and IP, or "Never"). Revoke button on active rows only, with a confirm dialog ("stops working immediately"), no step-up, then the list reloads. One line explains the scope: two monitor endpoints, aggregate data, no personal data.
* Create dialog: name 1..=64 characters (counted as code points), lifetime 1..=90 days (default 90, omitted from the request when 90). Local validation, plus server errors: 403 `reauth_required` shows "needs a recent sign-in" and a "Sign in again" button (the console has no in-place step-up flow, so this signs out, and the sign-in screen returns to the page); 409 shows "5 active credentials: revoke one first."; 400 `validation_failed` with `field` `name` or `expires_in_days` is shown at that field (`aria-invalid`, `aria-describedby`).
* One-time token: shown in a non-dismissible dialog (copy button, warning "Store it in your secret store now; it can't be shown again.", a "stored" checkbox enables Done). The token never enters react-query: `useCreateMonitoringCredential(onToken)` hands it to the page state and returns only the summary, with `gcTime: 0`. No storage, URL or logging. Closing the dialog unmounts it, so the value is gone from state and DOM.
* Dev fixture adapter (fixture mode only, absent from release builds: `check-no-fixtures` clean) mocks the three endpoints; the `monitoring` screen was added to `pnpm a11y`.

**Files created**: apps/admin/src/features/admin/MonitoringPage.tsx, apps/admin/src/features/admin/__tests__/MonitoringPage.test.tsx.
**Files modified** (apps/admin): src/api/{contracts,decoders,queries,errors}.ts, src/api/__tests__/contracts.test.ts, src/App.tsx, src/components/Shell.tsx, src/fixtures/adapter.ts, scripts/a11y.mjs.

**Tests**
* `pnpm typecheck` clean; `pnpm lint` clean (eslint, "All matched files use Prettier code style!").
* `pnpm test`: `Test Files  28 passed (28)`, `Tests  306 passed (306)`.
* `pnpm build` ok, `check-no-fixtures: dist/ is clean (9 markers checked)`.
* `pnpm a11y`: `monitoring: 0 violations, 23 rules passed`, all other screens 0 violations.
* New tests: decoders and every golden fixture; list with all four statuses, expiry warning boundary (3 days warns, 14 days does not), never-used, deleted creator; empty state; role gating (editor sees "Admin role required" and no request); create (default lifetime omitted, changed lifetime sent, local range and name-length checks, token shown once with copy, absent from query cache, mutation cache, sessionStorage, localStorage and DOM after Done, Esc does not dismiss); 403 reauth leading to sign-out and `/signin`; 409; 400 with `field`; revoke confirm, cancel, success with reload, failure; axe (list and create dialog, contrast excluded in jsdom, covered by `pnpm a11y`).

**Outstanding issues**: no real-backend run (stubbed fetch and fixture adapter only). "Step-up" is a sign-out and fresh sign-in because the admin console has no in-place re-authentication flow; the form input is lost on that round trip. The page does not show the 5-active limit before the user tries (the server enforces it with 409).
**Dependencies on other agents**: none. Lead: API.md still says "admin UI pending" in the Monitoring credentials paragraph and the `csl_contracts::monitoring` module doc; both can say the UI shipped (T2.53).
**Next steps**: manual check against a staging API (create, copy, poll `/v1/monitor/storage`, revoke, 401 on the next poll).

## 2026-12-07 T2.63: F-09d thumbnail refetch, PATCH decode, preview flip

**Tasks completed**
* Expired thumbnails: the contract and API.md give no expiry for `thumbnail_url` (only "presigned GET <= 10 min"), so an image `onError` is treated as likely expired. `ClipThumb` and `HoverPreview` call `refetchExpiredThumb`, which invalidates `['queue']`, `['collection']` and `['clip', id]` once per clip and URL (module guard, capped at 500 entries, shared by both components), then show the glyph. A fresh URL from the refetch swaps the image back in; the same URL never refetches again, so no loop.
* `useUpdateCollection` now decodes the PATCH response with `decodeCollection` (runtime validation; a malformed body raises the usual decode error) and writes the decoded collection into the `['collection', id]` cache; the list is refreshed by the existing invalidation.
* Hover preview: `previewPlacement()` (pure) picks `above` only when it does not fit below but fits above; `HoverPreview` measures on row `mouseenter` and cell `focusin` and sets `data-placement`; CSS `.hover-preview[data-placement='above']` anchors to the cell top. Still `aria-hidden`, `alt=""`, non-interactive; no focus or DOM-order change.

**Files created**: apps/admin/src/components/__tests__/clipParts.test.tsx.
**Files modified** (apps/admin): src/components/clipParts.tsx, src/api/queries.ts, src/styles/pages.css, src/features/collections/__tests__/CollectionDetailPage.test.tsx.

**Tests**: typecheck clean; lint clean; `Test Files  29 passed (29)`, `Tests  315 passed (315)` (9 new: refetch once and glyph, fresh URL swap and per-URL guard, no loop after remount, preview shares guard, placement function, hover flip, focus flip with a11y attributes, PATCH decoded value in cache, malformed PATCH rejected); build ok, `check-no-fixtures: dist/ is clean (9 markers checked)`; `pnpm a11y` 0 violations on all screens.

**Outstanding issues**: placement uses a fixed preview height (135 px + 8 px) matching the CSS width; jsdom has no layout, so flipping was tested with a mocked rect, not in a real browser. If an expired thumbnail comes from a view not backed by the three invalidated keys, only the glyph shows.
**Dependencies on other agents**: optional, Agent 08: an `thumbnail_expires_at` field would allow proactive refresh; not assumed here.
**Next steps**: check the flip in a real browser on the last queue rows.

## 2026-12-07 T2.79: review T77-01 (Medium) and T77-12 (Nit)

**Tasks completed**
* T77-01: the thumbnail "refetch once" guard is now a per-clip cooldown (`THUMB_REFETCH_COOLDOWN_MS`, 5 min, module-level Map keyed by clip id, capped at 500, pruned of expired entries). The URL no longer matters, so a re-presigned URL that also fails cannot trigger another refetch within the cooldown; the second failure shows the glyph and stops (doc comment now true). Failures in the same tick are batched per `QueryClient` in a microtask into ONE `invalidateQueries` call with a predicate that matches only `['clip', id]` for failing ids and `['queue']`/`['collection']` queries whose cached data holds one of those clips; it passes `cancelRefetch: false`, so an in-flight list fetch is never cancelled. `refetchExpiredThumb(qc, clipId)` lost its `url` parameter.
* T77-12: `useUpdateCollection` treats a `decode` ApiRequestError on the PATCH as success (resolves, no error UI), `onSettled` refetches `['collection', id]` and `['collections']` so the UI shows server truth, and logs `console.warn` only when `import.meta.env.DEV`.

**Files modified** (apps/admin): src/components/clipParts.tsx, src/api/queries.ts, src/components/__tests__/clipParts.test.tsx, src/features/collections/__tests__/CollectionDetailPage.test.tsx.

**Tests**: typecheck clean; lint clean; `Test Files  29 passed (29)`, `Tests  318 passed (318)` (new/replaced: new URL after refetch also fails -> no second refetch within cooldown; refetch again after cooldown; 20 failing thumbnails -> one invalidation; in-flight fetch not cancelled; predicate scope; malformed-but-successful PATCH is success, refetches and warns); build ok (`check-no-fixtures: dist/ is clean`); `pnpm a11y` 0 violations on all screens.

**Outstanding issues**: the vitest `TimeoutOverflowWarning` noise exists on the baseline too (not from this change). A clip whose thumbnail is still broken after the cooldown gets one more refetch per 5 minutes while the page is open (intended).
**Dependencies on other agents**: Agent 08, optional: server-side thumbnail decode check or `thumbnail_expires_at`, so broken posters are not served at all.
**Next steps**: none required.
