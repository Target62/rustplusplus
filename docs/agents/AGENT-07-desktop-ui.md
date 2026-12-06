# Agent 07: Desktop UI/UX (T1.07)

- Branch: `worktree-agent-a9c5317150d4caf57`, based on `caf12c5`.
- Scope: everything is under `apps/desktop/**`, plus this report. No root, shared-doc or other-crate
  files were changed, and `csl-contracts` was not modified.

## Tasks completed

### 1. Scaffold

- Stack: Tauri **2.13** (crate and CLI), React 19.3, TypeScript 6.0 strict, Vite 8, pnpm.
- Scripts: `dev`, `build` (runs tsc, then vite, then the prod-bundle fixture check), `typecheck`,
  `lint` (ESLint `strictTypeChecked` + react-hooks 7 + Prettier, zero warnings), `test` (Vitest +
  Testing Library), `screenshots`, `fixtures`, `tauri`.
- Dependencies:
  - Runtime: react, react-dom, lucide-react and the `@tauri-apps/*` packages only.
  - No UI kit, and no router library (a tiny hash router lives in `src/router.tsx`).
- Fonts: Inter variable and Barlow Condensed 600/700, bundled as woff2 files with their OFL license
  texts. There is no CDN.
- TypeScript is pinned to 6.0 because typescript-eslint 8.74 does not support TS 7.

### 2. Design system

- Brand: original name, wordmark and mark (a notched volt badge with a "C" arc and a record dot).
- Accent: **CSL Volt `#CBF23D`**.
- Tokens for surfaces, text, semantic colors, type, spacing, radii, shadows, motion and focus. Motion
  respects reduced-motion preferences.
- Contrast: every text token is ≥ 4.5:1 on every surface, enforced by a unit test.
- Window: frameless, with a custom title bar (drag region, recorder pill, window controls).
- Documented in `apps/desktop/DESIGN.md`.

### 3. Screens

All screens use the typed command/event layer `src/lib/api.ts`, whose names match API.md §5 exactly.

| Screen | What it shows |
|---|---|
| Home | Buffer hero (REC state, buffer meter, encoder, capture, fps, game); live match card with the latest feed; recent highlights; storage; quick facts |
| Clips | Virtualized grid; search (Ctrl+F); favorites, match, min-score and sort filters; multi-select (Ctrl/Shift-click, checkboxes) with bulk upload and delete; empty states that teach how clips are made |
| Clip viewer | Custom player: scrub bar with peak markers, frame step, speed, volume, fullscreen, keyboard shortcuts. Also rename, favorite, tags, upload, show in Explorer, delete; match context, score and kinds, file details, audio tracks |
| Tournament | Steam device-code sign-in (shows `user_code` and opens the browser); CSL link status; scoreboard; feed; five-item auto-clip readiness checklist |
| Uploads | Queue with progress, speed and ETA; pause, resume, retry, cancel; bandwidth shortcut; history |
| Settings | Video, Audio (honest "unavailable" level meters, device pickers from `list_audio_devices`), Replay, Clips, Uploads, Hotkeys (capture input plus in-app shortcut table), Account, About (version, folders, licenses, logs). Validation mirrors Rust; sticky save bar |

- **Toasts:**
  - Driven by `app://notification` and `app://clip-saved`.
  - The clip-saved toast shows a thumbnail and a "View" action.
  - Toasts pause on hover or focus.
- **Status:** pushed only through `app://status`. There are no polling loops and no idle timers.
- **Thumbnails:**
  - Generated client-side from a hidden `<video>` drawn to a canvas, encoded as WebP.
  - Cached in an in-memory LRU and in IndexedDB.
  - The cache decision is documented in DESIGN.md.

### 4. Tauri core (`apps/desktop/src-tauri`)

- **Package:** its own Cargo package with an empty `[workspace]`. It depends on `csl-contracts`
  through a path dependency.
- **Plugins:**
  - single-instance, which focuses the existing window;
  - opener;
  - notification, which sends a native notification when the window is hidden;
  - autostart, with a `--autostart` flag and a start-minimized option;
  - global-shortcut, for the save-clip and toggle-buffer accelerators from settings. They are
    re-registered whenever settings are saved, and a conflict produces a notice.
- **Tray:**
  - Menu items: open, a status line, start/stop buffer, save clip, quit.
  - The icon and tooltip reflect recording.
  - Items are disabled while the recorder is disconnected.
- **Window:** close hides to the tray.
- **Implemented for real:**

  | Command or area | Behaviour |
  |---|---|
  | `get_settings` / `save_settings` | JSON in the app config dir; atomic write; full validation that returns every field error; a corrupt file is moved aside |
  | Clip library | `ClipRepository` trait with a `JsonClipRepository` at `<app data>/library/clips.json`: query, filter, sort, paging, patch sanitization |
  | `delete_clip` | Can also delete the file; only regular `.mp4` files are deleted |
  | `reveal_clip` | Opens Explorer with the file selected |
  | `get_app_info`, `open_folder` | Implemented |
  | Asset protocol scope | Extended at runtime to the configured clips folder |
  | Logging | Daily rolling log files |

- **Security:**
  - Strict CSP and `freezePrototype`.
  - The capability file grants each app command individually through `build.rs`
    `AppManifest::commands`, plus minimal window/event permissions.
  - Asset scope covers only `$VIDEO/CSL Capture/**`.
- **Not integrated yet:** commands that depend on unintegrated parts return typed errors (see below).
  The UI shows honest disconnected states for them.

### 5. Quality

- Vitest: **112 tests in 9 files**:
  - contract fixtures (type-level and runtime);
  - library filtering, selection and bulk delete;
  - settings validation, save and discard, plus the disconnected audio state;
  - player controls;
  - toasts;
  - dialog focus trap and restore;
  - token contrast;
  - format and accelerator helpers.
- Rust: 13 tests:
  - settings validation and IO;
  - clip repo queries and persistence;
  - command helpers;
  - fixture freshness and round-trip.

### 6. Visual review

- `pnpm screenshots` starts Vite in fixture mode and captures 22 shots at 1440×900, DPR 1. It fails
  if the browser logs an error.
- I reviewed the shots and iterated on them. Fixes made:
  - the skip-link bar leaking into view;
  - muddy disabled primary buttons;
  - overlapping metadata on narrow cards;
  - empty space in the live card, now filled with the latest feed;
  - the volume thumb overlapping the fullscreen button;
  - viewer layout balance;
  - feed time wrapping and ordering;
  - the readiness bar filling from the wrong end;
  - invisible "unavailable" level meters;
  - a sparse Hotkeys page;
  - narrow empty-state steps;
  - "You" badge clipping.

## Files created

All paths are under `apps/desktop/` unless noted.

| Area | Files |
|---|---|
| Config | `package.json`, `pnpm-lock.yaml`, `tsconfig*.json`, `vite.config.ts`, `eslint.config.js`, `.prettierrc.json`, `.prettierignore`, `.gitignore`, `index.html` |
| Docs | `DESIGN.md`, `docs/screenshots/*.png` (22) |
| Scripts | `scripts/screenshots.mjs`, `check-prod-bundle.mjs`, `render-icons.cjs`, `make-dev-video.sh` |
| `src/lib` | `contracts.ts`, `api.ts`, `transport.ts`, `format.ts`, `settingsValidation.ts`, `thumbnails.ts`, `__fixtures__/*.json` (17, generated) |
| `src/state` | `store.ts`, `app.ts`, `useClips.ts` |
| `src/components` | `ui.tsx`, `Logo.tsx`, `Dialog.tsx`, `Toaster.tsx`, `TitleBar.tsx`, `Sidebar.tsx`, `ClipCard.tsx`, `clipBits.tsx`, `VirtualGrid.tsx`, `VideoPlayer.tsx`, `LiveScore.tsx`, `FeedList.tsx`, `HotkeyInput.tsx` |
| `src/screens` | `Home`, `Library`, `ClipViewer`, `Tournament`, `Uploads`, `Settings` (`.tsx`) |
| App shell | `src/App.tsx`, `src/main.tsx`, `src/router.tsx` |
| Styles | `src/styles/{tokens,base,layout,components,screens}.css` |
| Assets | `src/assets/{fonts,brand}` |
| Dev only | `src/dev/{fixtureTransport,clipQuery}.ts`, `src/dev/assets/dev-fixture-clip.webm` |
| Tests | `src/test/{setup,harness,schema}.ts`, `*.test.ts(x)` |
| Tauri | `src-tauri/`: `Cargo.toml`, `Cargo.lock`, `build.rs`, `tauri.conf.json`, `capabilities/main.json`, `icons/**` |
| Tauri source | `src-tauri/src/`: `lib.rs`, `main.rs`, `commands.rs`, `clip_repo.rs`, `settings_store.rs`, `state.rs`, `integration.rs`, `contracts_ext.rs`, `tray.rs`, `hotkeys.rs`, `logging.rs` |
| Tauri fixtures | `src-tauri/fixtures/samples.rs`, `examples/gen_fixtures.rs`, `tests/fixtures_up_to_date.rs` |
| Report | `docs/agents/AGENT-07-desktop-ui.md` (this file, at the repo root) |

## Tests and results

| Check | Result |
|---|---|
| `pnpm typecheck` | pass |
| `pnpm lint` (ESLint `--max-warnings 0` + Prettier) | pass |
| `pnpm test` | 112/112 pass |
| `pnpm build` | pass; prod-bundle check: **no fixture data** (fixture names, adapter, dev video, device code, all absent from `dist/`) |
| `cargo fmt --check` | pass |
| `cargo clippy --all-targets -- -D warnings` | pass |
| `cargo test` | 13/13 pass |
| `cargo check --target x86_64-pc-windows-msvc` | pass (embed-resource warns "GNU compiler is not supported"; this is expected on Linux and only skips the icon resource) |

All commands ran with `CARGO_BUILD_JOBS=2`.

**Bundle size:**

| File | Size | Gzip |
|---|---|---|
| JS | 359 KiB | 108 KiB |
| CSS | 55 KiB | 11 KiB |
| Fonts | 91 KiB | |
| Total `dist/` | 506 KiB | 211 KiB |

## Contract change requests (additive)

These types live in `src-tauri/src/contracts_ext.rs` (Rust) and `src/lib/contracts.ts` (TS) until
they can move. I propose adding them to `csl_contracts::desktop`:

1. **Command errors:**
   - `CommandError { code: ErrorCode, message: String, fields: Option<Vec<FieldError>> }`;
   - `ErrorCode` (snake_case): `recorder_unavailable | not_integrated | not_signed_in | not_found | validation_failed | io | internal`;
   - `FieldError { field, message }`.

   API.md §5 says commands fail with `{code}`, but no shared type exists yet.
2. **Device and encoder lists:**
   - `AudioDeviceInfo { id, name, kind: input|output, is_default }`, returned by `list_audio_devices`;
   - `EncoderInfo { id, name, vendor, codecs: Vec<VideoCodec>, hardware }`, returned by `list_encoders`.

   Both commands are in API.md, but their return types are not defined.
3. **App info:**
   - `AppInfo { name, version, identifier, tauri_version, protocol_version, config_dir, data_dir, logs_dir, clips_dir }`;
   - `FolderKind = clips | logs | data`.
4. **Feed:** `FeedItem { event_id, text, occurred_at }`, for a new `app://feed` event (human-readable
   kill and round lines for the Tournament feed).

**API.md additions** to document: commands `get_app_info`, `open_folder { kind }` and
`pause_upload { id }`, and the event `app://feed`.

The UI also relies on `UploadStatus::Paused`, which already exists in contracts.

## Honest-disconnected pending integration

The seams are `Recorder` and `Cloud` traits in `src-tauri/src/integration.rs`, currently backed by
`Disconnected*` implementations.

| Area | Commands | Today |
|---|---|---|
| Recorder IPC | `start_buffer`, `stop_buffer`, `save_clip_now`, `list_encoders` (and the tray and hotkey actions) | `recorder_unavailable`. Status reports `recorder_connected: false`. UI shows "Recorder offline", controls disabled with reasons, encoder list unavailable, level meters "Unavailable until the recorder runs" |
| Audio devices | `list_audio_devices` | `not_integrated`. Pickers fall back to "System default" with an explanatory note |
| Auth | `sign_in` | `not_integrated`. The Tournament page shows "Sign-in service not connected" |
| Auth | `sign_out` | Succeeds |
| Auth | `get_me` | Returns `null` |
| Uploads | `upload_clip`, `cancel_upload`, `pause_upload` | `not_integrated`. Toasts are warnings, not errors |
| Realtime | `app://highlight` / `app://feed` / `live_match` | Nothing is emitted until the realtime client exists |

## Outstanding issues

- **Thumbnails on Windows:** must be verified in WebView2. If asset-protocol responses lack CORS
  headers, the canvas is tainted and `toBlob` fails. The code already handles this: it falls back to
  the placeholder mark and does not retry. If it happens, add
  `Access-Control-Allow-Origin` for the asset protocol, or move thumbnail generation to the recorder
  (P2).
- **Not run end to end:** I could not run the Tauri window itself in this Linux sandbox. Everything is
  covered only by `cargo check` / clippy / tests and the browser fixture mode: window chrome, tray,
  global shortcuts and the native notification.
- **Icons:** the Windows icon resource is not embedded when cross-checking from Linux. It is embedded
  in a real Windows build.
- **Screenshot size:** the PNGs total about 6 MB. They can be dropped from git if repo size matters,
  since they are reproducible with `pnpm screenshots`.

## Dependencies on other agents

- **Recorder agent:** must implement the `Recorder` trait over recorder IPC. That covers status
  updates (pushed through `AppState::update_status`), the buffer controls, save-clip (emit
  `app://clip-saved` with `ClipMetadata` and `upsert` into the repository), encoders, audio devices
  and audio levels (a new event; the UI meter is ready).
- **Agent 08 (`csl-localdb`):** replaces `JsonClipRepository` with SQLite behind the same narrow
  `ClipRepository` trait (`list` / `get` / `upsert` / `update` / `remove`).
- **Backend / auth / uploads:** must implement the `Cloud` trait: device flow polling, `me`, the
  upload queue with progress events, and pause/resume.
- **Realtime client:** emits `app://highlight`, `app://feed` and `live_match` through status.
- **Contracts owner:** the change requests above.

## Recommended next steps

1. Land the contract additions, then switch `contracts_ext.rs` to re-exports.
2. Wire the real recorder and cloud clients behind the existing traits. No UI changes should be
   needed.
3. Run a Windows smoke test of the Tauri build: tray, hotkeys, notifications, asset protocol,
   thumbnails, autostart.
4. Add an `app://audio-levels` event, throttled to about 15 Hz, only while the Audio settings page is
   open.
5. Add Playwright visual regression against the committed screenshots in CI.
