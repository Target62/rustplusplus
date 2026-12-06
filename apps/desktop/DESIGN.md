# CSL Capture — desktop design system

CSL Capture is the desktop recorder for CSL tournament players. It should feel like gear: dark, dense,
fast and confident, closer to a hardware companion app than to a web dashboard. Everything here is
original CSL artwork. We benchmark *function* against other clipping apps but borrow none of their
names, layouts, colors or assets.

Source of truth: `src/styles/tokens.css` (tokens), `src/styles/components.css` (primitives),
`src/components/ui.tsx` (React primitives). Screenshots of every screen are in `docs/screenshots/`
(`pnpm screenshots`).

## Brand

**Name.** "CSL Capture": "CSL" is set in the display face; "Capture" is set in light caps with wide
tracking (`Wordmark` in `src/components/Logo.tsx`).

**Mark.** A volt badge whose top-right corner is cut at 45°: this is the *CSL notch*. A "C" arc wraps
a record dot. It works at 16 px in the tray and is drawn in SVG (`Logo.tsx`, `src/assets/brand/mark.svg`).
Tray and app icons are rendered from it by `scripts/render-icons.cjs`. The tray has an idle variant
and a recording variant (red dot).

**Notch motif.** The cut corner recurs on brand surfaces, and that is how CSL screens become
recognizable:

- Hero cards get a volt corner sliver (`.card--notch`).
- Score badges have a notched top-right corner.
- The active nav item has a volt rail.

Use the notch at most once per card. Never put it on every element.

**Voice.**

- Short and direct, written for players ("Save last 30 s", "Recorder offline").
- Never fake success. A disconnected component says so and tells the player what will unlock it.

## Color

Surfaces are near-black with a faint cool tint. Elevation comes from lighter layers plus hairline
borders, not from big shadows.

| Token | Value | Use |
|---|---|---|
| `--bg-0` | `#07080a` | Title bar, sidebar, deepest layer |
| `--bg-1` | `#0b0d10` | App canvas |
| `--surface-1` | `#111318` | Cards |
| `--surface-2` | `#171a20` | Inputs, nested panels |
| `--surface-3` | `#1e222a` | Hover, disabled primary buttons |
| `--surface-4` | `#262b34` | Pressed, popovers, empty meter segments |
| `--line-1..3` | white at 6 / 10 / 16 % | Hairlines, from subtle to strong |

**Accent: CSL Volt `#CBF23D`.** It is an electric yellow-green: unmistakable on black and distinct
from the usual purple/blue/red of gaming software.

- Use it for exactly one thing per view: the primary action, the active state, or the highlight score.
- Text on volt is `--volt-ink` (`#0a0b0d`, 15.3:1).
- When volt is used *as text* on dark surfaces, use `--volt-text` (`#d6f76a`).

**Semantic colors.**

| Token | Use |
|---|---|
| `--rec` `#ff4757` | Recording indicator and destructive actions. Red always means "recording" or "delete". |
| `--success` `#3ddc97` | Success |
| `--warn` `#ffb547` | Warnings, including "not connected yet" states |
| `--info` `#5cc8ff` | Queued uploads and informational notices |

Each semantic color also has a `-text` variant (text on dark surfaces) and a `-soft` variant (tinted
background at about 13 % alpha).

**Contrast.** `src/styles/tokens.test.ts` asserts that every text token is ≥ 4.5:1 on `bg-0`, `bg-1`
and `surface-1..3`. Ratios on `surface-1` / `surface-3`:

| Token | On `surface-1` | On `surface-3` |
|---|---|---|
| `text-1` | 17.0 | 14.6 |
| `text-2` | 8.6 | 7.4 |
| `text-3` | 5.6 | 4.8 |
| `volt-text` | 15.4 | 13.2 |
| `rec-text` | 7.4 | 6.4 |

`--text-disabled` is the only token that is exempt, as WCAG allows for disabled controls.

## Typography

| Role | Face | Notes |
|---|---|---|
| UI | Inter (variable) | 13–14 px body, 600–650 for labels |
| Display | Barlow Condensed 600/700 | Uppercase page titles, hero state, scores, durations, score badges |
| Mono | Cascadia Mono / Consolas (system) | File paths, keycaps |

Both bundled faces are OFL-1.1 woff2 files with their license texts in `src/assets/fonts/`. They are
served from the app itself, so there is no CDN and the strict CSP allows them.

Type scale (px): 11 / 12 / 13 / 14 / 16 / 20 / 26 / 34 / 48 (`--fs-2xs` … `--fs-4xl`).

- Eyebrows: 11 px caps with 0.08 em tracking.
- Every number that changes over time uses `tabular-nums` (`.tabular`) so it does not jitter.

## Spacing, radii, elevation

- **Spacing:** 4 px grid (`--s-1` = 4 … `--s-16` = 64). Cards use 20–28 px padding. The page gutter
  is 32 px.
- **Radii:** 4 (chips), 6 (buttons/inputs), 10 (thumbnails), 14 (cards), 18 (dialogs), pill (status).
- **Shadows:**
  - `--shadow-1`: hairline highlight plus a 1 px drop (cards).
  - `--shadow-2`: raised (hover).
  - `--shadow-3`: overlays (dialogs, toasts, save bar).

## Motion

Motion is fast and purposeful:

| Token | Value | Use |
|---|---|---|
| `--dur-1` | 90 ms | Hover and press feedback |
| `--dur-2` | 160 ms | Small reveals |
| `--dur-3` | 240 ms | Toasts, dialogs, save bar |

Easing curves: `--ease-out` for entrances and `--ease-spring` for the save bar pop.

Motion only ever confirms state, never decorates:

- The REC dot pulses.
- Toasts slide in and show a countdown hairline.
- The buffer meter fills.

When `prefers-reduced-motion: reduce` is set, every duration collapses to about 0 ms and the pulse
stops (`base.css`, `tokens.css`).

**Idle cost is zero.** No timers run while the app is idle:

- The video player's rAF loop runs only while playing.
- Toasts use a single timeout each.
- Status comes from pushed `app://status` events, never from polling.

## Focus and accessibility

- **Focus ring:** `--focus-ring` is a 2 px gap in the canvas color plus a 2 px volt ring. It appears
  on `:focus-visible` only, so it is visible on every surface, including volt buttons.
- **Keyboard:**
  - Everything is reachable in DOM order, and a skip link jumps to the main content.
  - Segmented controls are radiogroups that respond to arrow keys.
  - In the library, Ctrl+F focuses search and Esc clears the selection.
  - The player has J/K/L, arrows, `,` and `.` (frame step), `[` and `]` (speed), M, F, P (jump to
    peak), and Home/End.
  - The global hotkeys are configurable.
- **Dialogs** (`Dialog.tsx`):
  - Focus moves inside on open and is trapped there.
  - Esc closes the dialog, and focus returns to the trigger.
  - `aria-modal` is set and the dialog is labelled by its title and description.
- **Live regions:** toasts are announced politely, as are the match feed and the library count. Form
  errors use `role="alert"` and `aria-invalid`, and controls link to their description and error
  text through `aria-describedby`.
- **Meters and progress bars** expose `role="meter"` / `progressbar` with a value text. An
  unavailable audio level reads "Level unavailable"; it never reports 0 dB.
- **Page changes:** after navigation, focus moves to `<main>`.

## Layout and window chrome

- **Frameless window** (`decorations: false`, minimum size 1120×720) with a custom 40 px title bar:
  - Wordmark on the left.
  - Recorder status pill in the center (REC with time buffered, or "Recorder offline").
  - Minimize / maximize / close on the right.
  - Close hides the window to the tray; Quit is in the tray menu.
- **Drag region:** a single `data-tauri-drag-region` element sits behind the bar. Interactive
  children opt out with `pointer-events`, and double-clicking toggles maximize.
- **Sidebar** (236 px):
  - Navigation with live badges (LIVE for a running match, upload count).
  - A persistent "Save last 30 s" button. It is disabled with a reason while not buffering.
  - The account chip.
- **Content:** max 1480 px. Grids collapse to one column below 1280 px.

## Components

All components are in `src/components/ui.tsx` unless noted.

| Component | Variants and behavior |
|---|---|
| Button | primary (volt), secondary, ghost, danger, rec. Optional icon, keycap and busy spinner. A disabled primary turns neutral rather than dim volt. |
| IconButton | Always has an `aria-label`. |
| Card | Optional notch, plus `CardHeader` (eyebrow + title + actions). |
| Badge | Neutral, volt, success, warn, danger, info. |
| StatusDot | Optional pulse. |
| SegmentMeter | Buffer fill, buffer memory and audio levels. |
| ProgressBar | Uploads. |
| Toggle | `role="switch"`; the whole row is clickable. |
| Segmented | A radiogroup. |
| Slider | Value readout and a `--pct` fill. |
| NumberInput | Suffix. |
| Select | Custom chevron. |
| EmptyState | Every empty state explains *how* the content gets created (for example, the library's three-step "how clips are made"). |
| ScoreBadge / KindChips / UploadIndicator | `clipBits.tsx` |
| ClipCard | `ClipCard.tsx` |
| VideoPlayer | `VideoPlayer.tsx` |
| LiveScore | `LiveScore.tsx` |
| FeedList | `FeedList.tsx` |

**Score tiers** (badge color):

| Tier | Score | Badge |
|---|---|---|
| elite | ≥ 85 | Volt |
| high | ≥ 65 | Pale volt |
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
