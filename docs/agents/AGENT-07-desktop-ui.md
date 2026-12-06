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

---

## 2026-12-06 — T2.1b / T2.3: desktop core integration

Branch `worktree-agent-a0f2690b695dfa922`. I merged `claude/csl-capture-multi-agent-9c4sq9`
(817e64b, T2.1a + T2.2b). The merge was clean: nothing under `apps/desktop` conflicted.

### Tasks completed

- **Contracts.** I applied the AGENT-01 TS mirror items 1–14 to `src/lib/contracts.ts`:
  - New types: `UploadId`, `AudioSourceStatus` (on `RecorderStatus.audio`), optional
    `LiveTeam.alive`, `HighlightKind` `unknown`, `ServerMessage`/`ClientMessage`/`GoodbyeReason`,
    `ApiError`, `RegisterClipRequest`, `ClipConflict`, `TokenPair`, `DeviceTokenResponse`,
    `PageQuery`, `Health`, `ClipQueryInput`, `UpdateClipRequest`, `DeleteClipRequest`,
    `EncoderVendor`.
  - New fields: `include_voice_in_mix`, `upload_voice_tracks`, `AppInfo.api_base_url`.
  - New error codes: `recorder_error` and `network`.
  - The shared types now come from `csl-contracts`.
  - `rust-version` is set to 1.89.
  - Fixture round-trip tests are added in both Rust and TS. I added a `taggedOn()` schema
    helper for `AuthEvent`.
- **Desktop-local types** (`contracts_ext.rs`) that stay local: `ErrorCode`, `CommandError`,
  `AppInfo`, `FolderKind`, `FeedItem`, `RecorderHealth`, `RecorderProcessState`, `AuthEvent`,
  `FirstRunState`, `ExportResult`, `ClipThumbnail`. `ThumbnailUploadUrl` is removed; the code now
  uses the contracts types `DownloadUrl`, `ThumbnailUploadRequest` and `MAX_THUMBNAIL_BYTES`.
- **Recorder supervisor**
  - Runs `csl-recorder` as a sidecar. It uses a named pipe on Windows and stdio elsewhere.
  - Startup sequence: Hello check, then `Configure`, then `StartBuffer`. It polls `GetStatus`
    every 2 s.
  - `ClipSaved` adds the clip to the library and shows a toast.
  - Restarts use backoff and raise a notification; the app keeps a crash count. The restart
    policy uses `csl_capture::crash::classify_exit`: no restart after exit 0 or 2, restart with
    backoff after 1, 3, 0xC… or a kill.
  - Shutdown is graceful.
- **localdb.** It replaces the JSON store and migrates the old one. Settings are stored in the
  KV after validation.
- **Uploads**
  - csl-uploader with a localdb `UploadStateStore`, the auth token provider, progress events and
    the in-match throttle.
  - ADR-0013: before upload, `csl_capture::mux::remux_without_roles` removes the Voice and Mic
    tracks. It fails closed: if a private track is still in the output, nothing is uploaded.
  - Thumbnails: the UI makes a 640×360 JPEG, then the core sends POST {content_type, size_bytes},
    then a PUT of at most 512 KiB, then `complete`.
- **Auth**
  - Device flow that respects `slow_down`.
  - Tokens are kept in the keyring (a dev file is used as fallback on Linux).
  - Refresh is single-flight. `get_me`, `sign_out`, export and delete are implemented.
  - `reauth_required` and 429 responses get clear messages.
  - The UI receives `app://auth` events.
- **Realtime**
  - WebSocket with backoff, the Hello check, ping, idle timeout, and `Goodbye`/`Error` handling.
  - NTP time sync and the recorder's `GetClock` give a `ClockMapping`.
  - Auto-clip on `HighlightDetected` (ADR-0014).
- **ADR-0012**
  - The core removes `alive` from incoming data, drops `FeedEvent`, and turns `RoundEnded` and
    `MatchEnded` into feed text.
  - Highlight reveals and clips are held back until the round has ended.
  - UI: the alive pips are removed. The feed is now titled "Round results & your highlights"
    and carries a fair-play note.
- **Devices and tray.** Encoders come from `csl_capture::list_encoders()` and audio devices from
  `csl_audio::list_devices()`; both lists are empty when not on Windows. The hotkey sends
  `SaveClip`, and the tray follows the recorder status.
- **ADR-0013 UX**
  - New first-run privacy dialog (`components/FirstRun.tsx`): voice, mic and voice upload all
    start off.
  - New "Voice in the mix" and "Upload voice tracks" toggles with explanatory text.
  - Live audio meters read `status.recorder.audio`.
- **Settings**
  - Account section: Export my data, and Delete account behind a confirmation dialog.
  - About section: recorder health and the API endpoint.
  - Home explains a recorder crash or restart.
  - The TS `LIMITS` now match the Rust values (buffer 10–600 s, VBR max 150 000).
- **Packaging (F-13b).** The bundle config is applied: NSIS, `externalBin`, installer hooks and
  the updater config. `build.rs` writes an empty sidecar placeholder, so `cargo check` works
  without the binary.
- **Brand tokens.** Confirmed at `apps/desktop/src/styles/tokens.css`. I made no restyling
  changes.

### Dev setup

- `cargo build -p csl-capture --features dev-synthetic --bin csl-recorder` builds the recorder.
  The app finds it at `target/debug`.
- Optional debug overrides: `CSL_RECORDER_PATH` and `CSL_RECORDER_ARGS`.
- `CSL_API_URL` is a debug runtime override and accepts http. `CSL_API_BASE_URL` is the
  build-time setting and must be https. With neither set, cloud features return
  `not_integrated`.
- `scripts/check-windows.sh` runs the MSVC target check.

### Tests

- `cargo test`: 48 lib tests passed, including the real-recorder end-to-end test, plus 2 fixture
  tests passed.
- `cargo fmt --check`: clean.
- `cargo clippy --all-targets -D warnings`: clean.
- `check-windows.sh`: OK.
- `pnpm typecheck` and `pnpm lint`: clean.
- `pnpm test`: 126 tests in 11 files passed.
- `pnpm build`: "OK: no dev fixture data in the production bundle".
- `pnpm screenshots`: 26 shots captured, including new shots 23–26 (first run, recorder
  crashed, account, delete dialog). I reviewed them.

### INTEGRATION(lead) stubs

None remain from T2.1. The only `not_integrated` path left is cloud features in a build that has
no API URL configured.

### Outstanding issues

- The updater `pubkey` is empty and the updater plugin crate is not added, so the updater config
  does nothing yet. The key has to come from CI (`release.yml`, not my area).
- A failed thumbnail upload is only retried on the next `set_clip_thumbnail`.
- Untested on real Windows: the named pipe, the NSIS `$MultiUser` hook and the WASAPI and MF
  lists.

### Dependencies on other agents

- **API.md (lead/Agent 08)**
  - New commands: `get_recorder_health`, `set_clip_thumbnail`, `export_account_data`,
    `delete_account`, `get_first_run`, `complete_first_run`.
  - New events: `app://clip-updated`, `app://recorder`, `app://auth`.
- **Release (lead).** The updater key and endpoint need to be wired.

### Recommended next steps

1. Run a Windows smoke test of the installer and the recorder pipe.
2. Do the CSL brand pass (docs/brand/CSL-BRAND.md).
3. Add a retry queue for thumbnail uploads.

## 2026-12-06 — T2.7b: desktop CSL / 8v8.gg rebrand (+ T2.8 follow-ups)

Branch `worktree-agent-a812a4f6a86248552`, fast-forwarded to `claude/csl-capture-multi-agent-9c4sq9`
at 0e1feb5 (includes the T2.7a admin rebrand and T2.8 F-19/F-25). No conflicts. Not pushed.

Commits:

- 2919fae `desktop: add F-19 map field and reauth_required to the UI contracts`
- c8cc5d4 `desktop: rebrand the UI to CSL / 8v8.gg (tokens, fonts, art, motion)`
- 486cc2e `desktop: regenerate app and tray icons in the CSL palette`
- 66d57f1 `desktop: refresh screenshots, design doc and bundle checks for the CSL brand`

### Tasks completed

1. **Shared tokens.** `src/styles/csl-tokens.css` is a verbatim copy of
   `apps/admin/src/styles/csl-tokens.css`. `src/styles/tokens.node.test.ts` checks that the two
   files are byte-identical and that the import order is csl-tokens → fonts → tokens → base. The app
   layer (`tokens.css`) now only adds desktop tokens (type scale, spacing, layout), and a test
   checks that it never redefines a brand token.
   - All `--volt*` tokens became `--accent*`; `--rec*` became `--live*` / `--danger*`.
   - The AA variants are kept: accent text `#ff5964`, secondary `#6f9bff`, text-3 `#8b93a1`,
     white ink on red / hover / pressed / danger, and a red-hot focus outline with a 45 % halo.
   - The test computes contrast for every text token on every surface (including red and blue
     tinted rows), for ink on accents, and for focus (≥ 3:1).
   - The test fails on any `volt|lime|#cbf23d|notch|barlow|'Press Start|medal` in the sources,
     index.html, package.json or the icon script. It also fails on any `var(--x)` that is not
     defined.
2. **Fonts.** `@fontsource-variable/inter`, `@fontsource/roboto-condensed` (700, 800) and
   `@fontsource/kaushan-script` are bundled, so there is no network fetch (CSP `font-src 'self'`).
   Barlow and the vendored woff2 files and licences are removed. There is no Press Start 2P. A test
   checks that fonts.css only uses `@fontsource…/files/*.woff2` URLs and that no other stylesheet
   declares fonts or loads anything remote.
3. **Art.** The `cslBrandAssets()` Vite plugin (`vite.config.ts`) copies an allowlist from
   `assets/brand/csl` into the git-ignored `public/brand/` on dev and build. It throws if a file is
   missing or over 400 KB, and it is skipped under Vitest. `check-prod-bundle.mjs` checks
   `dist/brand` again (≤ 400 KB, .webp/.svg only). Usage:
   - `league-background.webp`: the Tournament login hero (logged out) and the first-run dialog
     backdrop.
   - Format banners: the live scoreboard (Tournament) and the clip viewer match card.
   - Map art (lead item 2) is shown only when `map` is present and normalises exactly to gobi,
     boulderfields or deadmans. Normalising ignores case, spaces, `_`, `-` and apostrophes.
     "Gobi Desert", "gobi2" and "Procedural Map" get no map art. Unknown maps fall back to the
     format banner, with the map name shown as text ("Procedural Map · NA hub"). The map is never
     guessed.
   - `csl-operator.webp`: the empty library and the empty home highlights
     (`EmptyState art="operator"`).
   - All images use `alt=""`, `loading="lazy"` and `decoding="async"`; the hero also uses
     `fetchpriority="low"`.
4. **Components** (`src/components/brand/`):
   - Crown and TopClipMark.
   - TierBadge, ported from admin. It is never rendered: the desktop has no tier data source, and
     a highlight score is never mapped to a tier.
   - FormatBanner, OperatorArt, `assets.ts` and `partner.ts`.
   - Elite score badges (≥ 85) carry the crown and read "Highlight score 95 of 100, top clip".
5. **Partner line.** "Official CSL partner" appears on Settings › About (a brand card with the
   wordmark), the login hero foot and the first-run dialog footer.
   - **The tray tooltip is unchanged.** It is the live status line ("CSL Capture — Replay buffer
     recording"). Windows truncates long tooltips, and the status is the useful part.
   - There is no Medal or "moments" wording and no League Highlights / XP claim. A test on the
     login screen checks this.
6. **Terminology.**
   - clan / roster, scrim / match / round, Highlights / clip.
   - "NA hub" / "EU hub": `hubLabel()` replaces `regionLabel()`.
   - "Login with Steam", "Logged in with Steam", "Log out".
   - "Team wipe" is kept.
7. **Performance and motion.** `src/lib/motion.ts` sets `<html data-motion="paused">` while the
   document is hidden or the native window is hidden to the tray or minimised. base.css then
   pauses every animation and turns off transitions.
   - WebView2 does not report a hidden or minimised window through `visibilitychange` (I checked
     this in the wry 0.58.2 and tauri-runtime-wry 2.13.0 sources). So the Tauri transport calls
     `isVisible()` / `isMinimized()` on `onResized` / `onFocusChanged`. This is event driven, with
     no polling. TitleBar pauses motion before it minimises or hides the window.
   - The capabilities gained `core:window:allow-is-visible` and `core:window:allow-is-minimized`.
     Both are read-only.
   - Reduced motion is honoured. The ember glow is static, there are no particles, and hero art is
     lazy-loaded.
8. **Icons.** The new mark is our own, `src/assets/brand/app-icon.svg`: a red badge with a white C
   and a record dot, a gold crown, on a black tile. `scripts/render-icons.cjs` regenerated
   `src-tauri/icons/*` and the two tray variants: idle (grey) and recording (red-hot dot). No league
   artwork is used in the icons. The window `backgroundColor` is now `#07080B`.
9. **Tests, a11y and screenshots.**
   - New tests:
     - `brand.test.tsx`: TierBadge tiers, art and the no-tier case; FormatBanner formats; map art,
       including case-insensitive matching and the unknown-map fallback; Crown a11y; the score
       badge; the operator empty state.
     - `motion.test.ts`, `brandAssets.node.test.ts` and `tokens.node.test.ts`.
     - FirstRun brand assertions.
     - Tournament league art, partner line, format banner and no-banner tests.
   - `pnpm a11y` is new (`scripts/a11y.mjs`). It runs axe-core WCAG 2.1 A/AA on 9 screens. It found
     three issues, which I fixed:
     - The clip-card link name did not contain its visible text. The overlays now sit beside the
       link.
     - Buttons were nested in the seek slider. The markers now sit beside it.
     - An inline link relied on colour alone. It is now underlined.
   - Screenshots were regenerated with `pnpm screenshots`: 30 shots, including the new
     09 login hero, 09b login dialog, 27 map art, 28 unknown map and 29 empty home. I reviewed them
     and fixed what I found: a focus-halo frame around the main area, login-hero text running over
     the art, and low contrast on the map-banner label.

**Lead T2.8 items.**

1. `map?: string | null` is added to `MatchContext` and `LiveMatch`, and `'reauth_required'` to
   `ApiErrorCode`. The schemas in `contracts.test.ts` are updated. The core copies `live.map` into
   the clip's match context, with a unit test.
2. Done, as described in Art above.
3. Uploader: the gaps are under "Dependencies on other agents". I did not edit
   `crates/csl-uploader`.
4. `samples.rs` already had `alive: None`. It failed only on the new `map` field, which is now
   fixed: sample A has no map, B has "Boulderfields" and C has "Procedural Map". `clip_list.json`
   is regenerated. `tests/fixtures_up_to_date.rs` compiles samples.rs and runs under `cargo test`;
   `examples/gen_fixtures.rs` also compiles it and is built by `cargo clippy --all-targets`.

### Files created / modified (apps/desktop)

- Created:
  - `src/styles/{csl-tokens.css,fonts.css,tokens.node.test.ts}`
  - `src/components/brand/{Crown.tsx,TierBadge.tsx,FormatBanner.tsx,OperatorArt.tsx,assets.ts,partner.ts,brand.test.tsx,brandAssets.node.test.ts}`
  - `src/lib/{motion.ts,motion.test.ts}`
  - `src/assets/brand/app-icon.svg`
  - `scripts/a11y.mjs`
  - `tsconfig.test.json`
  - Screenshots 09, 09b, 27, 28 and 29.
- Deleted: `src/styles/tokens.test.ts`, `src/assets/fonts/*`, and the screenshot
  `09-tournament-sign-in.png`.
- Modified:
  - All four stylesheets and `tokens.css`.
  - `main.tsx`, `ui.tsx`, `Logo.tsx`, `Dialog.tsx`, `FirstRun.tsx`, `TitleBar.tsx`, `Sidebar.tsx`,
    `LiveScore.tsx`, `ClipCard.tsx`, `VideoPlayer.tsx`, `clipBits.tsx` and all screens.
  - `lib/{api,transport,format,contracts}.ts` and `dev/fixtureTransport.ts`.
  - `vite.config.ts`, `package.json`, `pnpm-lock.yaml`, the tsconfigs, `.gitignore`,
    `.prettierignore` and `DESIGN.md`.
  - `scripts/{screenshots.mjs,check-prod-bundle.mjs,render-icons.cjs}`.
  - `src-tauri/{tauri.conf.json,capabilities/main.json,src/core.rs,src/realtime.rs,fixtures/samples.rs,icons/*}`.

### Tests and results

```
pnpm install                     Done in 792ms
pnpm typecheck                   tsc -b --noEmit (clean)
pnpm lint                        eslint --max-warnings 0 clean; All matched files use Prettier code style!
pnpm test                        Test Files 14 passed (14)   Tests 142 passed (142)   (119 before the new tests)
pnpm build                       built; OK: no dev fixture data in the production bundle.
pnpm a11y                        9 screens, 0 serious/critical, 0 minor
                                 OK: no serious or critical axe violations.
pnpm screenshots                 30 captured, no browser errors
src-tauri cargo fmt --check      clean
src-tauri cargo clippy --all-targets -- -D warnings   Finished (clean)
src-tauri cargo test             test result: ok. 48 passed; ... ok. 2 passed (fixtures_up_to_date); 0 failed
scripts/check-windows.sh --all-targets   Finished `dev` profile (x86_64-pc-windows-msvc)
```

**Bundle size** (`scripts/check-prod-bundle.mjs`, raw / gzip):

| | Before (Volt) | After (CSL) |
|---|---|---|
| JS | 366.9 / 110.9 KiB | 372.2 / 112.6 KiB |
| CSS | 54.5 / 11.0 KiB | 64.8 / 12.7 KiB |
| Fonts | 90.8 KiB (Inter latin, Barlow 600/700) | 233.2 KiB (Inter latin + latin-ext, Roboto Condensed 700/800 latin + latin-ext, Kaushan) |
| App shell total | 513.2 / 213.3 KiB | 671.1 / 359.2 KiB |
| Brand art (lazy, on demand) | 0 | 2073.8 KiB (largest file 358.5 KiB) |

The fonts are split by `unicode-range`, so the latin-ext files load only for names that need them.
Each piece of art loads only on the screen that shows it. Everything ships inside the installer;
nothing is fetched from the network.

### Outstanding issues

- The idle-CPU claim for the motion gate holds by construction (paused animations and an
  event-driven watcher), but it is not measured on Windows. BENCHMARKS.md still needs a measurement
  on a real Windows machine: hide the window to the tray and compare CPU/GPU with and without the
  gate.
- The `Tournament.test.tsx` test "closes the device-code dialog…" failed once in about 9
  full-suite runs under heavy parallel load. It passes in isolation and passed in the other 8 full
  runs. The likely cause is the 1 s default `waitFor` against the fixture's timers; the rebrand did
  not cause it. Watch it in CI.
- In the clip viewer side card, the compact 2v2 / 5v5 banners show part of the painted title
  behind our label, dimmed by the scrim. This is acceptable. A cropped compact variant of each
  banner from the art owner would look cleaner.
- TierBadge and the rank art (about 40 KiB) ship but stay unused until a ladder-tier source
  exists.

### Dependencies on other agents

- **csl-uploader owner (lead item 3; gap report, crate not edited):**
  - **`400 validation_failed` with `reason: not_mp4` at complete.** This is already permanent:
    `BackendError::is_retryable` treats 400 as not retryable, so the item becomes
    `Failed { retryable: false }`. There is no auto-retry, and the desktop disables "Retry upload"
    for it.
    - **Gap:** the `reason` field is dropped, because `ApiError` has only `code` and `message`. The
      player sees the raw string "backend: backend returned 400: validation_failed: uploaded
      object is not an MP4 video (…); upload discarded".
    - **Request:** parse `reason`, either as a typed `UploadError::Rejected { reason }` or as an
      optional `reason` on `ApiError` in csl-contracts. Then expose a player message such as "This
      clip file is not a valid MP4, so CSL Capture cloud rejected it. Re-save the clip to upload
      it." The desktop will map the reason once it is typed.
  - **`429 rate_limited` with `reason: upload_capacity` and `Retry-After: 60`** (on create upload).
    This is retryable today, but **Retry-After is ignored**: `HttpBackend::send` never reads
    headers, and `BackendError::Api` has no `retry_after` field. The worker uses its own backoff
    instead: 0.5 s → 30 s over 6 attempts, then auto-retry at 30 s → 600 s, 5 times. So it calls
    the API several times inside the 60 s window and can use up its attempts early.
    - **Request:** capture `Retry-After` (seconds or HTTP date) into
      `BackendError::Api { retry_after }`. Use `max(backoff, retry_after)` in `retrying()` and for
      `auto_retry.retry_at`, and do not count a capacity wait against `max_attempts`.
    - **Desktop UI request:** add a distinct `UploadStatus` (or failure reason) so the Uploads
      screen can show "Waiting for upload capacity" instead of "Upload failed".
- **Lead / installer owner:** the installer and the Windows "Apps" entry could say "Official CSL
  partner". I did not change them: the bundle metadata in `tauri.conf.json` is outside the UI
  scope, and the wording needs a lead decision.
- **Art owner (assets/brand/csl):** Diamond and Godly rank art are missing, so TierBadge shows a
  text chip for them. Compact crops of the format banners would help the side-card layout.
- **Contracts / API:** TierBadge needs a ladder-tier field, if CSL exposes one, before it can be
  shown.

### Recommended next steps

1. Measure idle CPU/GPU on Windows with the window hidden to the tray and minimised, and record
   the results in BENCHMARKS.md.
2. Implement the two csl-uploader items above, then map the typed reasons in the Uploads screen.
3. Run `pnpm a11y` in CI next to `pnpm test`.
4. Smoke-test the new icons on Windows: the tray at 100 % and 150 % scaling, the taskbar and the
   installer.
