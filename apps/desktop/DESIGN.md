# CSL Capture — desktop design system

CSL Capture is the desktop recorder for CSL (Competitive Scrim League, 8v8.gg) players. It should
feel like gear: dark, dense, fast and confident, closer to a hardware companion app than to a web
dashboard. It wears the CSL / 8v8.gg brand (docs/brand/CSL-BRAND.md v2, task T2.7b), shared with
the admin console. We benchmark *function* against other clipping apps but borrow none of their
names, layouts, colours, wording or assets.

Source of truth:

- `src/styles/csl-tokens.css`: shared brand tokens, a **byte-identical copy** of
  `apps/admin/src/styles/csl-tokens.css` (asserted by `src/styles/tokens.node.test.ts`). Edit it in
  admin first, then copy it here; never edit it in one app only.
- `src/styles/fonts.css`: bundled `@fontsource` faces. `src/styles/tokens.css`: desktop-only
  tokens (type scale, spacing, layout sizes). Import order in `main.tsx`: csl-tokens, fonts, tokens,
  base, layout, components, screens.
- `src/components/ui.tsx` (primitives) and `src/components/brand/` (Crown, FormatBanner, TierBadge,
  OperatorArt, brand assets, partner descriptor).

Screenshots of every screen are in `docs/screenshots/` (`pnpm screenshots`); `pnpm a11y` runs axe.

## Brand

**Name.** "CSL Capture": "CSL" in the heavy condensed display face, "Capture" in lighter caps with
wide tracking, and a small gold crown over "CSL" (`Wordmark` in `src/components/Logo.tsx`).

**Mark.** A CSL-red rounded badge with a white "C" and record dot (`src/assets/brand/mark.svg`,
`Mark` in `Logo.tsx`). The app icon (`src/assets/brand/app-icon.svg`) puts that badge on a black
tile under a gold crown. `scripts/render-icons.cjs` renders the app icons and two tray variants:
idle (grey crown and badge) and recording (red-hot dot). Our own mark: no CSL league artwork is
used in icons.

**Motifs.**

- **Red vs blue.** Your clan is red, the opponent blue (live scoreboard, clip versus line).
- **Crown.** Gold crown = top placement: elite highlight scores ("top clip"), the wordmark, the
  partner line. Never body text, never more than one per card.
- **Ember.** A static soft red radial glow behind hero art (`--ember`). No particles, no animation.
- **Accent rail.** Hero cards (`Card accent`) get a red top rail; the active nav item a red rail.

**League artwork** (owned by CSL, `assets/brand/csl/`). An allowlist (`BRAND_ASSETS` in
`vite.config.ts`) is copied to the git-ignored `public/brand/` at dev/build; the build fails if a
file is missing or over 400 KB, and `scripts/check-prod-bundle.mjs` re-checks `dist/brand`. Every
image is decorative (`alt=""`), lazy and async-decoded.

| Art | Where |
|---|---|
| `league-background.webp` | Login hero (Tournament, logged out) and the first-run dialog backdrop |
| Format banners (1v1 Solos, 2v2 Duos, 5v5 Quintet, 8v8) | Live match scoreboard, clip viewer match card (`FormatBanner`) |
| Map art (Gobi, Boulderfields, Dead Man's) | Instead of the format banner, only when the core reports `map` (F-19) and it matches one of these case-insensitively. Unknown maps are named as text over the format banner; we never guess a map. |
| `csl-operator.webp` | Empty library / home highlights (`EmptyState art="operator"`) |
| Rank badges | `TierBadge` (ported for parity). Not rendered: there is no ladder-tier data source on the desktop, and a highlight score is never shown as a tier. |

**Partner line.** "Official CSL partner" (`PARTNER_DESCRIPTOR`) appears on Settings › About, the
login hero and the first-run dialog footer. The tray tooltip stays a status line (see report).

**Voice and terms.**

- Short and direct, written for players ("Save last 30 s", "Recorder offline").
- CSL terms: clan / roster, scrim / match / round, Highlights and clips, NA hub / EU hub,
  "Login with Steam", "Team wipe". No Medal-style wording ("moments"), no XP or league claims.
- Never fake success. A disconnected component says so and tells the player what will unlock it.

## Colour

Near-black surfaces layered by elevation with hairline `--line-2` borders, CSL red as the single
primary accent, CSL blue as the secondary (opposing side, info), gold for the crown only.

| Token | Value | Use |
|---|---|---|
| `--bg-0` | `#07080b` | Title bar, sidebar, deepest layer |
| `--bg-1` | `#0a0d13` | App canvas |
| `--surface-1` / `-2` | `#0f1218` / `#12151c` | Cards / inputs, raised panels |
| `--surface-3` / `-4` | `#181c24` / `#1f242d` | Hover / pressed, menus |
| `--accent` | `#e01e2b` | Primary action, REC, active state; white ink (4.78:1) |
| `--accent-text` | `#ff5964` | Red used as text |
| `--secondary` / `-text` | `#2058e0` / `#6f9bff` | Blue side, info |
| `--live` | `#ff2b3a` | Live / recording dot |
| `--crown` | `#f5c832` | Crown motif only |
| `--success` / `--warn` | `#37d05a` / `#e8b23c` | States, always with an icon or label |

Each state also has a `-text` and a `-soft` variant. Red means primary, live or delete; it is always
paired with a label or icon.

**Contrast.** `src/styles/tokens.node.test.ts` asserts every text token is ≥ 4.5:1 on every surface
(including red/blue tinted rows), white ink on accent / hover / pressed / danger, and the focus
colour ≥ 3:1. The brief's `#6b7280` is `--text-disabled` only; `--text-3` is `#8b93a1`.

## Typography

| Role | Face | Notes |
|---|---|---|
| UI | Inter Variable | 13–14 px body, 600–650 for labels |
| Display | Roboto Condensed 700 / 800 | Uppercase page titles, hero state, scores, durations, team names |
| Accent | Kaushan Script | At most one word per screen (`.accent-script`, e.g. "Highlights" on the login hero) |
| Mono | Cascadia Mono / Consolas (system) | File paths, keycaps |

All faces are OFL-1.1 `@fontsource` packages bundled into the app (latin + latin-ext subsets, loaded
per `unicode-range`), so there is no CDN and the strict CSP (`font-src 'self'`) allows them.

Type scale (px): 11 / 12 / 13 / 14 / 16 / 20 / 26 / 34 / 48 (`--fs-2xs` … `--fs-4xl`).

- Eyebrows: 11 px caps with 0.08 em tracking.
- Every number that changes over time uses `tabular-nums` (`.tabular`) so it does not jitter.

## Spacing, radii, elevation

- **Spacing:** 4 px grid (`--s-1` = 4 … `--s-16` = 64). Cards use 20–28 px padding. The page gutter
  is 32 px.
- **Radii (hard-edged, brief §3):** 3 (chips, keycaps), 4 (buttons, inputs), 6 (thumbnails), 8
  (cards, dialogs), pill (status).
- **Shadows:** `--shadow-1` cards, `--shadow-2` raised, `--shadow-3` overlays. Hover on clip cards is
  a red ring plus soft red glow (`--accent-shadow`).

## Motion

| Token | Value | Use |
|---|---|---|
| `--dur-1` | 90 ms | Hover and press feedback |
| `--dur-2` | 160 ms | Small reveals |
| `--dur-3` | 240 ms | Toasts, dialogs, save bar |

Motion only ever confirms state, never decorates: the REC / LIVE dot pulses, toasts slide in, the
buffer meter fills. Brand art and the ember glow are static.

- **No endless loops on resting screens (P-H8).** The REC / LIVE pulse plays three times when the
  dot appears (recording starts, or the screen opens) and then rests on a static halo. An uploading
  clip shows a static cloud icon plus its percentage and bar, not a spinner. Infinite animations are
  kept for short waits only (button busy spinner, hotkey capture prompt).
- `prefers-reduced-motion: reduce` collapses every duration to 0 and stops the pulse.
- **Hidden means still.** `src/lib/motion.ts` sets `<html data-motion="paused">` while the document
  is hidden or the native window is hidden to the tray or minimised (watched through Tauri window
  events, because WebView2 does not report those through `visibilitychange`). `base.css` then pauses
  every animation and disables transitions, so a hidden window renders no frames.
- **Idle cost is zero.** No timers run while idle: the player's rAF loop runs only while playing,
  toasts use one timeout each, status comes from pushed `app://status` events, never polling.

## Focus and accessibility

- **Focus ring:** 2 px solid red-hot (`--focus`) outline with a 45 % red halo, on `:focus-visible`
  only.
- **Keyboard:**
  - Everything is reachable in DOM order, and a skip link jumps to the main content.
  - Segmented controls are radiogroups that respond to arrow keys.
  - In the library, Ctrl+F focuses search and Esc clears the selection.
  - The player has J/K/L, arrows, `,` and `.` (frame step), `[` and `]` (speed), M, F, P (jump to
    peak), and Home/End. Highlight markers are buttons beside (not inside) the seek slider.
  - The global hotkeys are configurable.
- **Dialogs** (`Dialog.tsx`): focus is trapped inside, Esc closes and focus returns to the trigger,
  `aria-modal` is set and the dialog is labelled by its title and description.
- **Live regions:** toasts, the match feed and the library count are announced politely. Form
  errors use `role="alert"` and `aria-invalid`, linked through `aria-describedby`.
- **Meters and progress bars** expose `role="meter"` / `progressbar` with a value text. An
  unavailable audio level reads "Level unavailable"; it never reports 0 dB.
- **Score badges** are `role="img"` ("Highlight score 95 of 100, top clip").
- Clip-card overlays sit beside the card link, so its name contains its visible text; links inside
  running text are underlined.
- **Page changes:** after navigation, focus moves to `<main>`.
- `pnpm a11y` runs axe-core (WCAG 2.1 A/AA) on the main screens and fails on serious/critical issues.

## Layout and window chrome

- **Frameless window** (`decorations: false`, minimum size 1120×720, background `#07080b`) with a
  custom 40 px title bar:
  - Wordmark on the left.
  - Recorder status pill in the centre (REC with time buffered, or "Recorder offline").
  - Minimize / maximize / close on the right; close turns red on hover.
  - Close hides the window to the tray; Quit is in the tray menu.
- **Drag region:** a single `data-tauri-drag-region` element sits behind the bar. Interactive
  children opt out with `pointer-events`, and double-clicking toggles maximize.
- **Sidebar** (236 px): navigation with live badges (LIVE, upload count), a persistent "Save last
  30 s" button (disabled with a reason while not buffering) and the account chip.
- **Content:** max 1480 px. Grids collapse to one column below 1280 px.

## Components

All components are in `src/components/ui.tsx` unless noted.

| Component | Variants and behaviour |
|---|---|
| Button | primary (red), secondary, ghost, danger, rec. Optional icon, keycap and busy spinner. A disabled primary turns neutral rather than dim red. |
| IconButton | Always has an `aria-label`. |
| Card | Optional `accent` (red top rail), plus `CardHeader` (eyebrow + title + actions). |
| Badge | Neutral, accent, success, warn, danger, info. |
| StatusDot | Optional pulse. |
| SegmentMeter | Buffer fill, buffer memory and audio levels. |
| ProgressBar | Uploads. |
| Toggle | `role="switch"`; the whole row is clickable. |
| Segmented | A radiogroup. |
| Slider | Value readout and a `--pct` fill. |
| NumberInput | Suffix. |
| Select | Custom chevron. |
| EmptyState | Explains *how* the content gets created; `art="operator"` shows the CSL operator over the ember. |
| Crown / TopClipMark | `brand/Crown.tsx` |
| FormatBanner | `brand/FormatBanner.tsx`: format banner or known-map art, label "5v5 Quintet · EU hub"; `compact` in side cards. |
| TierBadge | `brand/TierBadge.tsx`: CSL ladder tiers only; not rendered until a tier data source exists. |
| ScoreBadge / KindChips / UploadIndicator | `clipBits.tsx` |
| ClipCard | `ClipCard.tsx` |
| VideoPlayer | `VideoPlayer.tsx` |
| LiveScore | `LiveScore.tsx` (red vs blue sides) |
| FeedList | `FeedList.tsx` |

**Score tiers** (badge colour):

| Tier | Score | Badge |
|---|---|---|
| elite | ≥ 85 | Red with glow and gold crown ("top clip") |
| high | ≥ 65 | Deep red |
| mid | ≥ 40 | `surface-4` |
| low | below 40 | `surface-3` |

## Thumbnails

Thumbnails are generated client-side (`src/lib/thumbnails.ts`):

1. A hidden `<video>` loads the clip through the asset protocol.
2. It seeks to the highlight peak, or to 35 % of the clip for manual clips.
3. The frame is drawn to a 384×216 canvas and encoded as WebP (about 10–20 KB).

**Cache decision.** The cache has two tiers:

1. An in-memory LRU of object URLs (300 entries) for the session.
2. IndexedDB `csl-capture-thumbs` in the WebView2 profile, which persists across launches.

We chose the WebView profile over writing JPEGs next to the clips because:

- It needs no file-write permission from the UI and no extra Rust command.
- It never pollutes the user's Videos folder.
- It is wiped together with the app data.

Cache keys are `<clip id>:<size_bytes>`, so a re-encoded file never shows a stale frame. Deleting a
clip evicts its entries. Generation is lazy: only clips on screen (the grid is virtualized) are
decoded, at most two at a time, with a 10 s timeout. A clip that fails is not retried in the same
session, and it shows the placeholder mark.

When P2 brings recorder-side thumbnails into the SQLite library (`csl-localdb`), `getThumbnail` can
prefer those and keep this path as the fallback.

## Dev fixture mode

`pnpm dev` in a plain browser, outside Tauri, uses `src/dev/fixtureTransport.ts`:

- It serves the JSON fixtures that the Rust contract types serialize (`pnpm fixtures`).
- It uses a synthetic test-pattern video labelled "DEV FIXTURE VIDEO · NOT GAMEPLAY".

Pick a scenario with `?scenario=`:

| Scenario | What it shows |
|---|---|
| `live` (default) | |
| `signed_out` | The device-code sign-in flow |
| `disconnected` | What today's build shows without the recorder or backend |
| `empty` | An empty library |

Safeguards:

- The title bar shows a **DEV FIXTURES** badge while this adapter is active.
- The adapter is reachable only when `import.meta.env.DEV && !isTauri()`, so production builds
  tree-shake it.
- `scripts/check-prod-bundle.mjs` runs as part of `pnpm build` and fails the build if any fixture
  string, the fixture adapter or the fixture video appears in `dist/`.

## Security posture (UI side)

- **Strict CSP** in `tauri.conf.json`:
  - `default-src 'self'`; `style-src 'self'`, with no inline styles from the server.
  - Media and images only from `self`, `asset:`, `http://asset.localhost` and `blob:`.
  - IPC endpoints only for `connect-src`.
  - `freezePrototype` is on.
- **Asset protocol scope** covers only the clips folder: `$VIDEO/CSL Capture/**` by default. A custom
  folder is added at runtime when it is saved in Settings.
- **Capabilities** (`src-tauri/capabilities/main.json`) grant the app's own commands one by one,
  plus the minimal window/event core permissions. The UI cannot use shell, filesystem or opener
  plugin APIs directly.
