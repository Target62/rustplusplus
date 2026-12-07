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

## 2026-12-07 — T2.12: upload reasons, capacity waits, quarantine, F-38, M-4 (+ admin F-40)

Branch `worktree-agent-a2af124bcd45d3244`. I merged `claude/csl-capture-multi-agent-9c4sq9` twice
(the second time to pick up 5199be3, which includes `docs/reviews/code-review-2026-12.md`). There
were no conflicts. Nothing is pushed. The admin part (F-40) is summarized in AGENT-09-admin.md.

Commits (desktop):

- edde16d `desktop: upload failure reasons, capacity waits and clip quarantine in the core (F-35, F-41)`
- 8b5da9a `wip: desktop TS upload detail types` (committed before the merge; the message does not
  follow the `<area>:` convention, and the commit only holds the TS types finished in 06f7872)
- 06f7872 `desktop: show upload reasons, capacity waits and quarantine notes in the UI (F-35, F-41)`
- 9db90b3 `desktop: fix the flaky device-code dialog test deterministically (F-38)`
- ee302d5 `desktop: test upload reasons, capacity waits and quarantine handling (F-35, F-41)`
- e172178 `desktop: validate the golden contract fixtures against contracts.ts (M-4)`
- ccd5500 `desktop: drop the progress bar on rejected uploads; add quarantine screenshots and a11y page`

### Tasks completed

1. **F-35: upload failure reasons and capacity waits.** As the lead decided, csl-contracts is
   unchanged (no change to `UploadStatus` or `ApiError`). Everything is desktop-local:
   - `src-tauri/src/contracts_ext.rs` adds `UploadDetail { clip_id, waiting_for_capacity, reason,
     http_status, retryable, retry_after_at }` and the event `app://upload-detail`.
   - A new command `get_upload_details` is registered in build.rs and has a capability
     `allow-get-upload-details` and an autogenerated permission toml.
   - In `uploads.rs`, every Status and Progress event from `Uploader::snapshot()`
     (`QueueEntry.waiting_for_capacity` and `failure`) is turned into an `UploadDetail`.
     `retry_after_at` stays the same until a new failure arrives, so it does not drift on every
     tick. The reason is also read back from the `(reason: x)` suffix of a stored `Failed.error`,
     so it survives a restart.
   - `upload()` refuses permanent reasons (`not_mp4`, `quarantined`) with `validation_failed`, both
     for a stored failure and for a live queue failure.
   - `src/lib/uploadIssue.ts` (`describeUpload`) turns each `ApiReason` into the text the player
     sees:
     - `not_mp4`: "This file isn't a valid video… It will not be retried." Retry is off.
     - `quota_exceeded`: "Storage full". It names the limit and tier when the server message has
       them (`… of N bytes … (tier)`). Otherwise it says "Free up space".
     - `daily_upload_cap`: "Daily limit reached", with "retries automatically at HH:MM / in N
       minutes / later".
     - `upload_capacity`: "Waiting for upload capacity: CSL Capture cloud is busy. Your upload
       continues automatically." It shows "Next try …" when the time is known. This is shown as
       a wait (info tone, hourglass), not as a failure.
     - `quarantined`: see F-41. Retry is off.
     - An unknown reason gives "CSL Capture cloud refused this upload." The raw reason and error
       are under "Details", and Retry follows `retryable`.
     - "Logged out" (an auth error after revocation) keeps Retry, but it is only enabled once the
       player has logged in again.
   - The Uploads screen shows a per-row note with a `<details>` element for the raw text. The
     subtitle counts "· N waiting for capacity". A new "Needs attention / Rejected by CSL
     Capture cloud" section lists rejected clips. They have no progress bar, a disabled Retry and
     no Cancel.
   - The clip badge (`ClipCard` / `UploadIndicator`) shows the hourglass for a capacity wait and a
     danger shield for quarantine. In the clip viewer, Upload/Retry is disabled for permanent
     failures, and the Cloud side card shows the same note.
2. **F-41: realtime `clip_quarantined` and `Goodbye{SessionRevoked}`.**
   - `core.rs` passes `ServerMessage::ClipQuarantined` to `uploads.on_quarantined`. That stores
     `Failed{error: "clip quarantined by CSL Capture cloud: <token> (reason: quarantined)",
     retryable: false}`; the token is sanitized and at most 64 characters. It then emits
     `clip-updated` and an `upload-detail` (reason `quarantined`), plus a Warning notice
     ("Upload rejected … It will not be retried. The clip is still on this PC."). The clip shows a
     persistent note in the Uploads screen and the viewer, and it is never auto-retried or retried
     by hand.
   - On `Goodbye{SessionRevoked}`, `realtime.rs` closes the socket and drops the session locally
     (`Auth::session_revoked`, with no logout or refresh call). It tells the handler (a single
     "Logged out" notice) and returns `End::SignedOut`. The loop then waits for a new sign-in, so
     it never tries to reconnect.
3. **F-38: the flaky "closes the device-code dialog…" test.** The root cause was in the product
   code, plus two timing assumptions in the test:
   - `Tournament.tsx` subscribed to auth outcomes in a passive effect that runs only after the
     dialog has rendered. An outcome that arrived earlier (a fast core, or a slow CI run where the
     fixture's 4 s auto-approve timer fired first) was lost, and the dialog stayed open. The
     effect now checks the current outcome when it subscribes.
   - The test clicked "Login with Steam" while it was still busy (disabled until `meStore`
     loads). It now waits for the button to be enabled.
   - The fixture transport gains `?device_auth=manual|deny_now`. The test drives the outcome
     through the transport (`emitEvent`) instead of the wall-clock timer.
   - A new regression test, "handles an outcome that arrives before the dialog is open", fails
     with the old Tournament.tsx and passes with the fix.
   - There are no retries, no longer sleeps and no skips.
4. **M-4: golden-fixture drift guard for the desktop.** The desktop's own fixtures are generated
   from the Rust types and guarded by `fixtures_up_to_date.rs`. However, nothing checked
   `tests/integration/fixtures/contracts` against the hand-written `contracts.ts`.
   - The strict schemas moved to `src/test/contractSchemas.ts`, with new schemas for
     UploadDetail, ServerMessage (with `clip_quarantined`), ClientMessage, the API DTOs and the
     settings sub-objects. `contracts.test.ts` proves at compile time that 54 schemas are
     type-identical to `contracts.ts`.
   - The new `src/lib/goldenContracts.node.test.ts` reads the golden files in place, so there is
     no copy to keep in sync. Every golden file must either match a strict schema (148 files) or
     be listed as not mirrored, with a reason (recorder IPC, clock, telemetry, core-only upload
     plumbing, staff API). A new or changed golden file fails the test.
   - A mutation check (dropping `clip_quarantined`, renaming `bytes_per_sec`) failed the expected
     two files.
5. **Screenshots** (only those this work changes):
   - Regenerated: 03-clips, 04-clips-selection and 05-clips-filtered (the capacity-wait
     hourglass on clip 3), and 11-uploads.
   - New: 30-clip-viewer-quarantined and 31-uploads-rejected (Details expanded).
   - I reviewed them all. The a11y suite gains the page `clip-viewer-quarantined`.

### Files created / modified (desktop)

- Rust (src-tauri):
  - `src/contracts_ext.rs`, `src/hub.rs`, `src/lib.rs`, `src/commands.rs`, `src/uploads.rs`,
    `src/core.rs`, `src/auth.rs`, `src/realtime.rs`
  - `build.rs`, `capabilities/main.json`, `permissions/autogenerated/get_upload_details.toml`
  - `fixtures/samples.rs`, `tests/fixtures_up_to_date.rs`
- TS:
  - `src/lib/contracts.ts`, `src/lib/api.ts`, `src/lib/uploadIssue.ts` (new),
    `src/state/useUploadIssue.ts` (new), `src/state/app.ts`
  - `src/components/clipBits.tsx`, `src/components/ClipCard.tsx`
  - `src/screens/Uploads.tsx`, `src/screens/ClipViewer.tsx`, `src/screens/Tournament.tsx`
  - `src/dev/fixtureTransport.ts`, `src/test/harness.ts`
  - `src/styles/components.css`, `src/styles/screens.css`
- Fixtures: `src/lib/__fixtures__/clip_list.json` and `upload_details.json` (new), both
  regenerated with `pnpm fixtures`.
- Tests:
  - New: `src/lib/uploadIssue.test.ts`, `src/screens/Uploads.test.tsx`,
    `src/test/contractSchemas.ts`, `src/lib/goldenContracts.node.test.ts`.
  - Modified: `src/lib/contracts.test.ts`, `src/screens/Tournament.test.tsx`.
- Scripts: `scripts/screenshots.mjs` and `scripts/a11y.mjs`. The six PNGs listed above are under
  `docs/screenshots/`.

### Tests performed + results

```
(cd apps/desktop && pnpm install && pnpm typecheck && pnpm lint && pnpm test && pnpm build && pnpm a11y)
  All matched files use Prettier code style!
  Test Files  17 passed (17)
       Tests  314 passed (314)
  OK: no dev fixture data in the production bundle.
  clip-viewer-quarantined 31 rules passed, 0 serious/critical, 0 minor
  OK: no serious or critical axe violations.            (10 pages)
(cd apps/desktop/src-tauri && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test)
  fmt clean; clippy clean
  test result: ok. 53 passed; 0 failed   (lib)
  test result: ok. 2 passed; 0 failed    (fixtures_up_to_date)
F-38: src/screens/Tournament.test.tsx (7 tests) run 20 times
  idle:                                   pass=20 fail=0   (run twice: during the fix and at the end)
  under load (8 busy loops, load avg ~14.7): pass=20 fail=0
  regression test fails with the old Tournament.tsx, passes with the fix
```

New Rust tests:
- `uploads::reasons_are_read_back_from_the_failure_text`
- `uploads::details_carry_reason_capacity_wait_and_a_stable_retry_time`
- `core::quarantined_clip_fails_for_good_and_the_player_is_told`
- `core::revoked_session_is_explained_once`
- `auth::revoked_session_is_dropped_locally_without_calling_the_api`
- The realtime revoked-session test now checks the handler call and `End::SignedOut`.

### Outstanding issues

- **Typed limit and tier.** The quota limit and tier come from parsing the server's message text
  (`quotaFromError`). If the wording changes, the UI falls back to "storage is full" with no
  number, which is honest but less helpful.
- **Retry time during a capacity wait.** During a capacity wait inside a run, the uploader does
  not expose its next retry time, so the note reads "continues automatically" without a time. The
  time is only shown once a run has failed with `Retry-After`.
- **Uploads after revocation.** An upload queued after `SessionRevoked` fails as an auth error. It
  shows as "Logged out", and Retry becomes available after the player logs in again. It is not
  retried automatically after re-login.
- **Commit message.** 8b5da9a has a non-conforming message (`wip:`). It sits under a merge, so I
  did not rewrite history.

### Dependencies on other agents

- **Agent 06 (csl-uploader):**
  - Carry `limit_bytes` / `tier` as typed fields on `UploadFailure` for quota and daily-cap
    errors, so the desktop stops parsing text.
  - Expose the capacity-wait retry time (or Retry-After) in `QueueEntry` while a run is waiting.
  - The automatic retry ignores `Retry-After` for `daily_upload_cap`. It should wait at least
    that long.
- **Agent 06 / Agent 01:** decide whether to re-queue uploads that failed with "not signed in"
  automatically after re-login.
- **Lead:** record the desktop golden-fixture guard (M-4) in TESTING.md. It runs as part of
  `pnpm test` (`src/lib/goldenContracts.node.test.ts`).

### Recommended next steps

1. Once Agent 06 adds typed limit and tier fields, drop `quotaFromError` and show them directly.
2. Add a Playwright e2e test for "quarantine arrives while the Uploads screen is open", using the
   fixture transport's `emit`.
3. When a new golden fixture lands, classify it in `goldenContracts.node.test.ts` (mirror it, or
   list why the desktop does not need it).

## 2026-12-07 — T2.13c: desktop round-2 security fixes, T2.13b follow-ups, installer partner line, F-47, P-H8

Branch `worktree-agent-a65d362ed6028b1fd`. Nothing is pushed.

Merges:
- 8a81b62: merged 2874aad (T2.13b) as the first coordinator message asked.
- a5be7ca: merged c4ed175 as the coordinator's update asked. c4ed175 contains 2874aad, so the
  earlier merge only adds history. On conflict I kept the lead's TS mirror from c9d418b
  (`sources?: AudioRole[] | null`) and re-added only `'reauth_required'` (SEC-204).
- 8b81f70: merged the lead head d427dda (T2.15 backend) before the final verification. No
  conflicts.

Commits (desktop):

| Commit | Summary |
|---|---|
| 9d07053 | lock update for SEC-203 (rusqlite 0.43, time 0.3.55, plist 1.10 / quick-xml 0.42) |
| b5033cc | round gate keyed by match_id (M-3) |
| 82b1f2d | ClipSaved untrusted, recorder identity checks (SEC-205), uuid moved to dev-deps (m-17) |
| 9209237 | SEC-201 upload gate decides from the file and fails closed |
| 5c750fc | `--parent-pid` / `--clips-root`, restart on folder change, unsafe clips folders refused (SEC-205, SEC-206) |
| 9e7a9e2 | asset scope follows the clips folder and shrinks when it changes (SEC-210) |
| 30deab9 | deletion copy, re-login on `reauth_required`, shared Steam sign-in (SEC-204, SEC-207) |
| 333f031 | realtime 429 back-off with Retry-After; thumbnails the backend would discard are refused (F-47) |
| 76e2dc1 | server-supplied sign-in and storage URLs are checked; thumbnail PUT follows no redirects (SEC-211) |
| d6314b7 | HTTP/WebSocket/TLS logs clamped to info whatever `CSL_LOG` says (SEC-214) |
| 2a74054 | brand-art copy refuses symlinked, escaping or non-WebP files (SEC-215) |
| 72e0b72 | "Official CSL partner" in the installer pages and the bundle metadata |
| 589d74a | no endless animations on resting screens (P-H8) |
| bc36cf6 | `server_shutdown` goodbye handled explicitly, with a backoff test (T2.15 extra) |

### Tasks completed

1. **SEC-203 (desktop lock).** I updated the lock only; no manifest ranges changed for this.
   - `cargo audit` reports 0 vulnerabilities.
   - `cargo deny … --config .github/deny-desktop.toml check advisories licenses bans sources`
     passes.
   - 4 unmaintained warnings remain, all transitive, with no maintained release to move to:

     | Crate | Advisory | Comes from |
     |---|---|---|
     | chrono | RUSTSEC-2026-0543 | serde_with; in the lock only: `cargo tree --target all -i chrono` prints nothing, so it is not in the build |
     | zbus_names | RUSTSEC-2026-0371 | the Linux zbus stack |
     | zvariant | RUSTSEC-2026-0370 | the Linux zbus stack |
     | zvariant_derive | RUSTSEC-2026-0372 | the Linux zbus stack |

     The zbus crates are not in the Windows build.
2. **M-3: round gate keyed by match_id** (`src-tauri/src/round_gate.rs`, `core.rs`).
   - A missed `MatchEnded` no longer opens the next match early.
   - A `RoundEnded` or `MatchEnded` from another match is ignored.
   - `match_over` forgets the match.
   - Tests: `missed_match_ended_does_not_open_the_next_match`,
     `round_ended_of_another_match_is_ignored`, `match_over_forgets_the_match`,
     `m3_round_gate_is_keyed_by_match_id`.
3. **SEC-205: recorder output and identity are untrusted.**
   - `ClipSaved` is accepted only for a pending clip id, and only for exactly the requested file:
     a regular `.mp4` (not a symlink) whose canonical path is inside the canonical clips folder
     (`core.rs::verify_saved_path`). A rejected path shows a "Clip not added" notice. The library
     stores the path the app requested, never the reported one.
   - `delete_clip(delete_file)` refuses files outside the current or default clips folder.
   - Identity checks: `Hello.pid` must equal the spawned child's pid. On Windows, the pipe
     server's pid (`GetNamedPipeServerProcessId`, `launcher.rs::pipe_peer`, with a SAFETY comment)
     must match too.
   - The session id now comes from the OS CSPRNG (`getrandom`): 32 characters, rejection
     sampling.
   - The recorder gets `--parent-pid <own pid>` and `--clips-root <folder>`.
   - A changed clips folder restarts the recorder (`RecorderHandle::restart`): a graceful exit,
     not counted as a crash and without backoff. A restart request is also honoured during a
     backoff wait and after a fatal start.
4. **SEC-206: clips-folder validation** (`settings_store.rs::clips_dir_problem`).
   - Uses `csl_contracts::paths::check_local_dir`, which refuses UNC, device, relative and `..`
     paths.
   - Also refuses a whole drive and the profile folder itself.
   - On Windows, `csl_capture::win::fs::is_local_drive` requires a fixed local drive.
   - The TS mirror is `settingsValidation.ts::clipsDirProblem`.
   - Tests: `sec_206_clips_folder_must_be_a_local_folder`, plus the integration test
     `security_round2::sec2_206` (green).
5. **SEC-207 / F-47.**
   - **Delete dialog wording.** It now names what is removed: the account, uploaded clips,
     highlights, and your name as editor on clips you reviewed. A "Kept after deletion" note says
     match telemetry is kept for up to 90 days and rosters and results are kept.
   - **SEC-204 (`reauth_required`).**
     - A 403 `reauth_required` maps to the new `ErrorCode::ReauthRequired` (Rust, TS and fixtures).
     - The dialog then offers "Log in again", which runs the device flow (the shared
       `useSteamSignIn` hook, also used by Tournament).
     - When the login completes, the deletion is retried, but only if `get_me` returns the same
       SteamID. Otherwise it shows "Nothing was deleted".
   - **WebSocket upgrade 429** (`realtime.rs`).
     - `connect` now returns a typed `ConnectError::Status { code, retry_after }`.
     - A 429 waits `max(backoff, Retry-After)`. Retry-After is read as delta-seconds and clamped
       to 1 s..300 s. An HTTP-date or a bad value means 30 s.
     - A 429 does not invalidate the token; only a 401 does (exact status, no more substring
       match).
   - **Thumbnails** (`uploads.rs::check_thumbnail`, `thumbnails.ts::isUploadablePoster`).
     - Accepted only at 128 B..512 KiB, starting with SOI plus a JFIF APP0 or Exif APP1 header,
       matching what the backend checks.
     - The UI checks before the IPC call; the core checks again.
6. **SEC-210.**
   - The static `assetProtocol` scope is now empty.
   - At startup and on every change, the current clips folder is allowed and the previous one is
     forbidden. Forbid wins in Tauri, and an allow entry cannot be removed.
   - Going back to a folder used earlier in the same run shows the notice "Restart to play clips
     here".
7. **SEC-211** (`src-tauri/src/url_policy.rs`).
   - **`verification_url`** is opened only if it is https and on the API origin (scheme, host and
     port). A debug build with an http API base may use http on that same origin.
   - **Thumbnail PUT** URLs must be https with no userinfo, on an allowed host:
     - the API host;
     - `*.r2.cloudflarestorage.com` (the backend's default R2 endpoint);
     - the hosts in the build-time `CSL_UPLOAD_HOSTS` (comma-separated; `.example.com` allows
       sub-domains), for a custom `CSL_R2_ENDPOINT`.
   - The PUT uses a separate client with `redirect::Policy::none()`.
   - In debug builds, an http loopback API may use http loopback storage (local backend and
     tests).
   - Tests: `sec_211_verification_url_must_be_https_on_the_api_origin`,
     `sec_211_storage_urls_are_https_on_allowed_hosts`,
     `sec_211_thumbnail_put_does_not_follow_redirects`.
8. **SEC-212 (desktop side).** `prepare_for_upload` now decides from the file, not from the
   library metadata (`probe_audio_tracks`, `moov` only).
   - Unidentified tracks and a Mix with unknown sources count as "may carry voice", so they are
     stripped.
   - After the remux, if a kept track may still carry voice, the upload is refused.
9. **SEC-214** (`logging.rs`). A second global filter (`Targets`) caps these targets at `info`,
   whatever `CSL_LOG` says: hyper, hyper_util, h2, reqwest, tungstenite, tokio_tungstenite,
   rustls. This keeps the `bearer.` token in `Sec-WebSocket-Protocol` out of support logs. Test:
   `sec_214_third_party_stacks_never_log_below_info`.
10. **SEC-215** (`vite.config.ts::readBrandArt`). A brand-art source must be a regular file (lstat,
    no symlink) whose realpath is inside `assets/brand/csl`. It must be ≤ 400 KB and start with
    `RIFF…WEBP`. The checked bytes are the bytes written, so there is no check-then-copy gap.
    Tests in `brandAssets.node.test.ts` cover symlinks, an escaping directory link, a fake WebP,
    a missing file and an oversized file.
11. **m-16, m-17, m-18.**
    - **m-16** was already handled in T2.12, and I verified it: `ClipQuarantined` →
      `uploads.on_quarantined` marks the clip failed (not retryable), shows a notice and sends an
      upload detail; test `quarantined_clip_fails_for_good_and_the_player_is_told` in `core.rs`.
      - Retry stays off on purpose: the server will refuse the same bytes again.
      - The review's "offer a re-upload" is therefore not done; it is listed under outstanding
        issues.
    - **m-17**: `uuid` moved to dev-dependencies.
    - **m-18** is the same issue as SEC-201 and is fixed by it.
12. **SEC-201 desktop upload gate** (`uploads.rs::prepare_for_upload`, `media.rs`).
    - If "Upload voice tracks" is on, the original file is uploaded.
    - If the file carries no voice, the original is uploaded, with the track metadata rebuilt from
      the probe.
    - Otherwise the voice tracks are removed with `remux_without_roles`, and the metadata is
      rebuilt from `RemuxInfo.audio_tracks`.
    - The upload is refused (`ValidationFailed`, clear message) in two cases:
      - a kept track may still carry voice;
      - no audio would be left. The message is the "unknown mix" text if any `sources` is `None`.
    - The original file is never uploaded as the fallback.
    - `private_tracks` uses `tracks_may_contain_private_audio`.
    - UI changes:
      - The clip viewer marks "Voice is in the game-audio mix" or "Unknown mix content (older
        clip)".
      - The Settings copy explains that voice in the mix affects uploads.
    - Test: `sec_201_voice_in_the_mix_is_never_uploaded_without_opt_in`.
13. **Installer "Official CSL partner"** (ADR-0015 amendment 2).
    - `tauri.conf.json` bundle metadata:

      | Field | Value |
      |---|---|
      | `publisher` | "CSL Capture (Official CSL partner)" (shown in Apps & features; also the `Software\<publisher>` registry key Tauri's NSIS uses) |
      | `shortDescription` | "Official CSL partner: replay buffer and auto-clipping for CSL tournament players" |
      | `longDescription` | starts with "Official CSL partner." and ends with "not affiliated with or endorsed by Facepunch Studios or Easy Anti-Cheat" |
      | `copyright` | "Copyright (c) 2026 CSL Capture. Official CSL partner." Tauri's template uses it as `BrandingText`, so the line appears at the bottom of every installer page, and as `LegalCopyright`. |

    - `windows/installer-hooks.nsh` sets the welcome text (`MUI_WELCOMEPAGE_TEXT`) and the finish
      text (`NSIS_HOOK_PREFINISHPAGE` → `MUI_FINISHPAGE_TEXT`). Both carry the partner line and
      the non-affiliation line.
    - I checked Tauri's current `installer.nsi` template: the hooks file is included before the
      MUI page macros, and it does not define those texts itself.
    - The product name stays "CSL Capture".
    - Test: `installerBranding.node.test.ts`. It checks the product name, the partner line in all
      four fields and in both pages, and that any Facepunch/EAC mention is a non-affiliation
      statement.
    - `check-updater-config.sh` still passes.
14. **P-H8: home-screen animations.**
    - The REC/LIVE pulse (`.status-dot--pulse::after`) plays 3 times (about 4.8 s) when the dot
      appears, then rests on a static `box-shadow` halo.
    - An uploading clip shows a static `CloudUpload` icon; its percentage and bar show the
      progress. The `.spin` rule was removed.
    - Short-wait loops (busy button spinner, hotkey capture prompt) are unchanged.
    - DESIGN.md (motion section) is updated.
15. **T2.15 extra (coordinator).**
    - `Goodbye{token_expired}`: already handled. The client invalidates the access token and
      reconnects after 200 ms with the backoff reset (existing test
      `connects_syncs_time_and_handles_goodbyes`).
    - `Goodbye{server_shutdown}`: now an explicit arm that reconnects with the normal jittered
      backoff without touching the token. New test
      `server_shutdown_goodbye_reconnects_with_backoff` (close 1001, reconnect gap ≥ 0.45 s,
      no invalidation).

### P-H8 measurements (before/after)

Method:
- `NODE_PATH=/opt/node-tools/node_modules nice -n -5 node tools/perf/ui_bench.mjs idle 4 20`.
- Headless Chromium with software GL on the shared 4-vCPU Linux container; this is not WebView2.
- Vite dev server in fixture mode, 1440×900, dark.
- 4 reps × 20 s per condition, interleaved.
- CPU is % of one core, summed over all browser processes.
- Load average: 2.64 before, 1.09 after.

| Route / condition | Before (p50, infinite anims) | After (p50, infinite anims) |
|---|---|---|
| home, animations running | **15.7 %** (min 15.4, max 16.5), 3 | **0.5 %** (min 0.5, max 0.9), 0 |
| home, `data-motion=paused` | 0.0 % | 0.0 % |
| home, reduced motion | 0.0 % | 0.0 % |
| tournament-live, running | **3.6 %** (min 3.4, max 4.5), 1 | **0.4 %** (min 0.3, max 0.4), 0 |
| tournament-live, paused / reduced | 0.1 % / 0.0 % | 0.0 % / 0.1 % |

The 3 home animations were the title-bar REC pulse, the hero status pulse and the uploading
spinner. On tournament-live it was the REC pulse. The lead should copy these rows into
BENCHMARKS.md (H8). WebView2 confirmation is still part of F-36.

### Files created / modified (apps/desktop only)

- Rust (`src-tauri/src/`):
  - modified: `round_gate.rs`, `core.rs`, `recorder/launcher.rs`, `recorder/supervisor.rs`,
    `media.rs`, `uploads.rs`, `settings_store.rs`, `lib.rs`, `auth.rs`, `contracts_ext.rs`,
    `realtime.rs`, `logging.rs`
  - new: `url_policy.rs`
- Crate config and data (`src-tauri/`):
  - `Cargo.toml` (getrandom; uuid moved to dev-dependencies), `Cargo.lock`
  - `tauri.conf.json`, `windows/installer-hooks.nsh`
  - `fixtures/samples.rs`
- Frontend (`src/`):
  - modified: `lib/contracts.ts`, `test/contractSchemas.ts`, `lib/format.ts` (+ test),
    `lib/thumbnails.ts`, `lib/settingsValidation.ts` (+ test), `lib/__fixtures__/*.json`
    (regenerated), `lib/contracts.test.ts`, `lib/goldenContracts.node.test.ts`,
    `screens/ClipViewer.tsx`, `screens/Settings.tsx` (+ test), `screens/Tournament.tsx`,
    `dev/fixtureTransport.ts`, `components/clipBits.tsx`, `components/brand/brandAssets.node.test.ts`,
    `styles/components.css`, `styles/screens.css`
  - new: `components/SteamSignIn.tsx`, `lib/thumbnails.test.ts`,
    `components/brand/installerBranding.node.test.ts`
- Also in `apps/desktop`: `vite.config.ts`, `DESIGN.md`

### Tests performed (final run after merging d427dda)

```
pnpm install && pnpm typecheck && pnpm lint && pnpm test && pnpm build && pnpm a11y
  tsc -b --noEmit: ok; eslint --max-warnings 0 + prettier --check: ok
  Test Files  19 passed (19)    Tests  339 passed (339)
  vite build ok; OK: no dev fixture data in the production bundle.
  a11y: 10 pages, OK: no serious or critical axe violations.
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test && cargo audit   (apps/desktop/src-tauri)
  test result: ok. 70 passed; 0 failed   (lib)
  test result: ok. 2 passed; 0 failed    (fixtures)
  cargo audit: 0 vulnerabilities; warning: 4 allowed warnings found (unmaintained: chrono, zbus_names, zvariant, zvariant_derive)
cargo deny --manifest-path apps/desktop/src-tauri/Cargo.toml --config .github/deny-desktop.toml check advisories licenses bans sources
  advisories ok, bans ok, licenses ok, sources ok   (exit 0; duplicate/wildcard warnings only)
bash .github/scripts/check-updater-config.sh
  updater config OK (plugin not linked: inert; endpoints https)
cargo test -p csl-integration-tests --test security_round2
  test result: ok. 8 passed; 0 failed
```

Not run here:
- `cargo check --target x86_64-pc-windows-msvc` of the desktop crate fails locally because
  aws-lc-sys needs the MSVC toolchain, so the new Windows FFI was not compiled here:
  - `launcher.rs::pipe_peer`, which calls `GetNamedPipeServerProcessId`;
  - the `is_local_drive` call in `settings_store.rs`.

  I reviewed both by hand. The CI `rust-windows` job covers them.
- The NSIS pages were not built: there is no Windows or NSIS toolchain here.

Cleanup: `node_modules`, `dist`, `src-tauri/target`, the empty `src-tauri/binaries/` placeholder
(git-ignored) and the generated `public/brand/` were deleted.

### Outstanding issues

1. **Windows-only checks still to run on hardware:**
   - the pipe-server pid check and the `--parent-pid` exit;
   - the `is_local_drive` refusal of network and removable drives;
   - the NSIS welcome and finish texts, the branding line, and the Publisher shown in Apps &
     features (a pre-release install under the old publisher key `Software\csl\…` may need a
     manual uninstall);
   - the P-H8 idle numbers on WebView2 (F-36).
2. **SEC-210 limit:** going back to a clips folder used earlier in the same run needs an app
   restart before its clips play (the notice says so). This is a Tauri scope limitation.
3. **Re-login session:** after the SEC-204 re-login, the old refresh-token family is replaced
   locally but not revoked on the server. It expires on its own.
4. **SEC-211 allow-list:** a release that uses a custom `CSL_R2_ENDPOINT` must also set the
   build-time `CSL_UPLOAD_HOSTS`. Without it, thumbnail uploads fail closed (logged as a
   warning). Multipart part URLs are checked in `csl-uploader` (Agent 06), not here.
5. **m-16 re-upload:** a quarantined clip still cannot be re-uploaded from the UI, on purpose
   (the same bytes would be refused again). If product wants a "re-upload anyway" action, it
   needs a backend rule for re-registering a quarantined clip.
6. **Unmaintained transitive crates** remain (see item 1), with no fixed release.

### Dependencies on other agents

- **Agent 09 (admin):** the admin TS mirror of `reauth_required` and of `sources` is theirs. SEC-215
  for `apps/admin/vite.config.ts` should reuse `readBrandArt` / `isWebp` from the desktop config,
  or a copy of them.
- **Agent 06 (uploader):** SEC-017/SEC-211 for multipart part URLs in `csl-uploader` (https
  only, host allow-list, no redirects). The desktop allow-list rule is in `url_policy.rs` if a
  shared version is wanted.
- **Agent 08 (backend):**
  - Store and return the optional `AudioTrackInfo.sources` with clip metadata, so staff tools
    can see whether a Mix carried voice.
  - Optionally list the allowed presign hosts in `/v1/health` or a config endpoint, which would
    replace the build-time `CSL_UPLOAD_HOSTS`.
- **Agent 13 (DevOps/CI):**
  - Set `CSL_UPLOAD_HOSTS` in the release build if R2 uses a custom domain.
  - Keep the desktop `cargo deny` step on `.github/deny-desktop.toml`.
- **Lead:**
  - Copy the P-H8 before/after rows into BENCHMARKS.md.
  - Note in TASKS.md that T2.15's `token_expired` / `server_shutdown` goodbyes are handled on the
    desktop.

### Recommended next steps

1. Run the Windows checks from outstanding issue 1 on a test PC. Run the F-36 WebView2 idle
   procedure and record it in BENCHMARKS.md.
2. Once CSL confirms the R2 custom domain, set `CSL_UPLOAD_HOSTS` in the release workflow.
3. Revoke the previous refresh family after a re-login, for example with a
   `POST /v1/auth/logout` of the old token before storing the new pair.

## 2026-12-07 — T2.20 (F-59): uploader URL policy, auth_restored, UploadDetail limits, re-login revoke; security round 3 (SEC-302, SEC-303, SEC-304, SEC-312)

Security round 3 (2d9c7b5) was merged into this branch first (956d43f).

### Tasks completed

1. **SEC-211 / SEC-304: uploader URL policy (0ca4dff).**
   - The uploader is built with `UploaderConfig { url_policy: url_policy::uploader_policy(api_base), .. }`.
     This is `UrlPolicy::for_api(api_base, parse_host_list(CSL_UPLOAD_HOSTS))`, the same allow-list as
     the desktop's own presign checks.
   - **Dev only:** a new desktop feature `dev-loopback = ["csl-uploader/dev-loopback"]`. With it, and
     only when the API base is `http://` on a loopback host, the policy calls `.allow_loopback_http()`.
     Run it with `pnpm tauri dev --features dev-loopback`.
   - **Release guard** in `src/lib.rs`:
     `#[cfg(all(feature = "dev-loopback", not(debug_assertions)))] compile_error!(...)`.
   - Proof that a release build cannot have it:
     - `cargo check --release --features dev-loopback` fails with
       ``error: the `dev-loopback` feature is dev only (http loopback upload storage); never build a release with it``,
       then ``error: could not compile `csl-capture-desktop` (lib)`` (exit 101).
     - `cargo tree -e normal,features -i csl-uploader`: the default build shows only feature
       `"default"`. With `--features dev-loopback` it shows `csl-uploader feature "dev-loopback"`.
       The feature is never on by default.
   - Tests (`url_policy.rs`):
     - `sec_211_uploader_policy_uses_the_same_allow_list`;
     - `sec_211_uploader_policy_refuses_http_without_the_dev_feature` (without the feature);
     - `sec_211_dev_loopback_allows_http_loopback_only_for_a_local_api` (with the feature).
2. **`auth_restored()` only after a sign-in or re-login (422a511, refined in d9c6860).**
   - Routine token refreshes never call it.
   - Since SEC-302, it is called from `UploadService::account_confirmed`, only on a newly confirmed
     session generation, and only after other accounts' items have been held.
3. **UploadDetail `next_retry_at`, `limit_bytes`, `tier` (422a511).**
   - Additive, `#[serde(default)]`, nullable. Updated together: the TS mirror, the decoder schema,
     `isIdle`, the fixture transport and `pnpm fixtures`.
   - `uploadIssue.ts` wording:
     - The limit and tier come from the typed detail, falling back to the server message, e.g.
       "(5.0 GB per 24 h on the player tier)". The tier is the server's string; no tier name is
       invented.
     - "Next try in 4 minutes." / "retries automatically at 14:05" come from `next_retry_at`.
     - `next_retry_at: null` means retries are used up: "Automatic retries are used up: use Retry
       to try again." / "Retry it at …".
     - A capacity failure after the retries are used up reads "Cloud busy" (not waiting).
4. **SEC-312: the old session is revoked after a re-login (fec1a81).**
   - `poll_device` keeps the replaced session. `revoke_replaced()` sends `POST /v1/auth/logout` with
     the old access token, or with one refreshed from the old refresh token, which revokes the old
     family. A 401 counts as already gone.
   - This runs after a re-login completes and on sign-out.
   - **Session generations:** without them, the revoke would make the realtime server send
     `Goodbye{session_revoked}` on the old socket and sign out the new session.
     `Auth::session_revoked(generation)` ignores revocations of a replaced generation, and
     `realtime.rs` reconnects with the new session.
   - Tests:
     - `relogin_revokes_the_replaced_session_on_the_server`;
     - `revocation_of_a_replaced_session_reconnects_with_the_new_one`.
5. **SEC-302: queued uploads are bound to the account that queued them (d9c6860, f7961d4).**
   csl-uploader is unchanged; all of this is in the desktop's own KV store.
   - **Owner record:** every enqueue records `upload_local:<id> = {owner: user id, held, voice_opt_in}`
     before the item can start.
   - **Session end:** sign-out, `session_revoked`, an expired session and `delete_account` all go
     through `on_signed_in(false)`, which calls `UploadService::session_ended(true)`. It:
     - clears the confirmed account;
     - pauses every queued, uploading or auto-retrying item, marked `held`;
     - deletes the staging copies.
     `delete_account` also cancels the deleted account's items (`account_deleted`).
   - **Sign-in:**
     - `sign_in_started()` clears the stored account, so a crash during sign-in restarts with
       everything held.
     - On `Complete`, the queue is held (`session_ended(false)`), then `GET /v1/me` names the
       account, then `account_confirmed(user_id, generation)` runs.
     - That account's held items resume, re-prepared if their staging copy is gone. Every other
       item stays or becomes held. Then `auth_restored()` runs.
     - `get_me` confirms in the same way after a restart.
   - **Token gate:** `UploaderTokens` hands out a token only for the session generation that was
     confirmed. Between a sign-in and its confirmation, or after a sign-out, every request fails as
     an auth error instead of running with a token of an account the item may not belong to.
   - **Start-up:** `LocalDbStateStore::with_gate` loads items that belong to other accounts, or
     whose owner is unknown, as `Paused` + `held`. This also applies to every item while no account
     is confirmed.
   - **UI:**
     - `UploadDetail.reason = "other_account"` reads "Another account": "This upload was queued
       while another account was signed in, so it will not upload to your account. Cancel it, then
       upload the clip again to send it with your account." Resume is disabled, the icon is `UserX`,
       and the core refuses it too (`validation_failed`).
     - Items queued by an older build (`owner_unknown`) stay paused until the signed-in player
       resumes them, which adopts them.
   - Tests:
     - `sec_302_queue_as_a_sign_out_sign_in_as_b_nothing_uploads`: queue as A, sign out, sign in
       as B, and nothing registers into B, the item stays paused with `other_account`, B's resume is
       refused, and A signing in again resumes it into A;
     - `sec_302_startup_holds_uploads_of_anyone_but_the_confirmed_account`;
     - TS: `describeUpload: uploads of another account (SEC-302)` (3 tests) and
       `uploads queued by another account (SEC-302)` in `Uploads.test.tsx`.
6. **SEC-303: withdrawn voice consent reaches queued items (d9c6860).**
   - Turning "Upload voice tracks" off re-runs the SEC-201 gate (`prepare_for_upload`) on queued
     items that were prepared with voice, or whose tracks may carry voice:
     - **Runnable items:** at once. Pause, wait for the run to stop, cancel, then re-queue the
       stripped copy.
     - **Paused or failed items:** on Resume or Retry.
     - **At start-up:** they are held.
   - If the gate refuses (e.g. voice only in the Mix), the player gets an "Upload stopped" notice
     and nothing is sent.
   - Test `sec_303_turning_voice_off_reaches_queued_uploads`: enqueue with voice on, pause, turn
     voice off, resume, and the new registration has no Voice/Mic track. A runnable item is
     re-prepared automatically. No part is presigned.
7. **Bug found by the SEC-303 test, fixed in d9c6860.** The `NotUploaded` event of the cancel inside
   a re-prepare is handled after the fact, and it deleted the new staging copy. Staging removal for
   ended entries now skips clips that are being prepared (`preparing` set) or are queued again.
8. **Test inputs changed:** the existing daily-cap and capacity-exhausted tests in
   `uploadIssue.test.ts` gained `next_retry_at` in their detail inputs, so their expected texts
   stay true under the F-59 rules. The expected texts did not change.

### Files

- Created: none.
- Modified (all under `apps/desktop`):
  - `src-tauri/Cargo.toml`
  - `src-tauri/src/lib.rs`
  - `src-tauri/src/url_policy.rs`
  - `src-tauri/src/auth.rs`
  - `src-tauri/src/realtime.rs`
  - `src-tauri/src/core.rs`
  - `src-tauri/src/uploads.rs`
  - `src-tauri/src/contracts_ext.rs`
  - `src-tauri/fixtures/samples.rs`
  - `src/lib/contracts.ts`
  - `src/test/contractSchemas.ts`
  - `src/state/app.ts`
  - `src/dev/fixtureTransport.ts`
  - `src/lib/__fixtures__/upload_details.json`
  - `src/lib/uploadIssue.ts`
  - `src/lib/uploadIssue.test.ts`
  - `src/screens/Uploads.tsx`
  - `src/screens/Uploads.test.tsx`
  - `src/components/clipBits.tsx`
- Commits:
  - 0ca4dff, fec1a81, 422a511, merge 956d43f, d9c6860, f7961d4, and this report.

### Tests performed

```
pnpm install && pnpm typecheck                 # tsc -b --noEmit: no errors
pnpm lint                                      # eslint clean; "All matched files use Prettier code style!"
pnpm test                                      # Test Files 19 passed (19); Tests 347 passed (347)
pnpm build                                     # OK: no dev fixture data in the production bundle.
pnpm a11y                                      # OK: no serious or critical axe violations.
cargo fmt --check                              # clean
cargo clippy --all-targets -- -D warnings      # clean (also with --features dev-loopback)
cargo test                                     # test result: ok. 78 passed; 0 failed (lib) + 2 passed
cargo test --features dev-loopback             # test result: ok. 78 passed; 0 failed
SEC-302/303 tests repeated 8x                  # 3 passed each run (~0.6 s)
cargo audit                                    # exit 0; 4 allowed warnings (unmaintained chrono, zbus_names, zvariant, zvariant_derive)
cargo deny ... check advisories licenses bans sources   # advisories ok, bans ok, licenses ok, sources ok
bash .github/scripts/check-updater-config.sh   # updater config OK (plugin not linked: inert; endpoints https)
cargo check --release --features dev-loopback  # fails as intended (compile_error!), exit 101
cargo test -p csl-integration-tests --test security_round3 sec3_ok_211
  # FAILED (expected, see Outstanding issue 1): "apps/desktop/src-tauri/Cargo.toml: `dev-loopback`
  # enabled outside [dev-dependencies] (section [features])"
```

Cleanup: `node_modules`, `dist` and `src-tauri/target` were deleted.

### Outstanding issues

1. **`security_round3::sec3_ok_211_dev_loopback_is_never_a_normal_dependency_feature` fails.**
   - The test forbids `dev-loopback` outside `[dev-dependencies]`, and forbids `allow_loopback_http`
     in desktop sources.
   - The coordinator asked for exactly this design: a dev-only desktop feature plus a
     `compile_error!` release guard. The guard is the stronger proof, since a release with the
     feature cannot be built.
   - The test was not changed: it is outside my paths. See the dependencies below.
2. **Windows checks:** the desktop crate's `cargo check --target x86_64-pc-windows-msvc` still needs
   the MSVC toolchain (aws-lc-sys). This change adds no Windows-only code.
3. **Re-prepared uploads start from 0.** SEC-302 resume after the staging copy was deleted, and the
   SEC-303 re-prepare, abort the old multipart session and send the clip again. Correct, but the
   earlier progress is lost.
4. **Uploads queued by an older build** are held as `owner_unknown` until the player resumes or
   cancels them. Nothing uploads automatically after the update.
5. **SEC-304(b):** an R2 wildcard host still needs an explicit host list
   (`CSL_UPLOAD_HOSTS` / an account-host variable) from the release build.
6. **If `GET /v1/me` fails right after sign-in** (e.g. offline), uploads stay held until the next
   `get_me` or the next upload request. Both confirm the account and resume them. This is
   fail-closed on purpose.

### Dependencies on other agents

- **Agent 11/12 (security / integration tests):** update `sec3_ok_211` in
  `tests/integration/tests/security_round3.rs` to allow:
  - the desktop's `[features] dev-loopback = ["csl-uploader/dev-loopback"]` when `src/lib.rs`
    carries the `compile_error!` guard (`all(feature = "dev-loopback", not(debug_assertions))`);
  - the `#[cfg(feature = "dev-loopback")]` call of `allow_loopback_http` in `url_policy.rs`.

  Alternatively, assert the guard directly.
- **Agent 06 (uploader):**
  - Optional: an `owner` field on `UploadItem` and an owner filter in `auth_restored()`, which
    would let the desktop drop its KV owner record. Not required: the desktop fix is complete
    without it.
  - Optional: a matching `compile_error!` guard for `dev-loopback` in csl-uploader itself.
- **Agent 13 (DevOps/CI):**
  - Add a dev script for `tauri dev --features dev-loopback`.
  - Make sure release workflows never pass `--features` to the desktop build.
  - Set `CSL_UPLOAD_HOSTS` for the R2 hosts.
- **Lead:**
  - Mark F-59, SEC-302, SEC-303, SEC-304 (desktop) and SEC-312 as done in TASKS.md.
  - Note the `sec3_ok_211` conflict.

### Recommended next steps

1. Land the `sec3_ok_211` update together with this branch, so CI stays green.
2. On a test PC, run the SEC-302 scenario end to end with two Steam accounts:
   1. queue as A;
   2. sign out;
   3. sign in as B;
   4. check that nothing appears in B's library;
   5. sign in as A again and check that the upload finishes.
3. Add the SEC-301 UI once the recorder/audio contract field lands.

## 2026-12-07 — T2.24: SEC-301 desktop (whole-PC game audio fallback: setting, status warning, clip note, upload gate)

Built on the lead's integration commit 868c4f4. That commit already had the `samples.rs` compile fix,
the regenerated fixtures and the TS mirrors (`GameAudioMode`, `RecorderStatus.game_audio_mode`,
`AudioSettings.allow_system_loopback_fallback`) with their schemas. They were not redone.

### Tasks completed

1. **Settings toggle (331e8a7).**
   - It sits in Settings → Audio, inside the Game audio source block, under the Game controls. It is
     bound to `audio.allow_system_loopback_fallback` and is off by default.
   - Label: "Record all system audio if game-only capture is unavailable".
   - Help text (`FALLBACK_HELP` in `src/lib/gameAudio.ts`): "Off (default): on a PC where game-only
     capture isn't supported (it needs Windows 10 version 2004 or later), clips have no game audio.
     On: CSL Capture records everything your PC plays instead, which **captures every app's sound,
     including voice chat**. Clips recorded this way are treated like voice clips: their game audio
     is removed from uploads unless “Upload voice tracks” is on."
   - The switch is disabled while Game audio is off.
   - The help text is now the switch's accessible description. `Toggle` sets `aria-describedby`
     whenever it has a description, so this applies to all toggles.
   - Copy that was no longer always true:
     - Game source: "Only RustClient.exe — never your music or browser, unless the whole-PC fallback
       below is in use."
     - "Voice in the mix": now says the fallback is the exception.
     - First run (305f03f): "By default, CSL Capture records Rust's game audio only."
   - **Round trip:**
     - TS: the draft is the stored `AppSettings` updated with spreads, so new and unknown fields are
       sent back unchanged. The test injects an unknown `future_section`, toggles, saves, and checks
       that the stored object is exactly the input with only the flag flipped.
     - Rust (da1e105): `sec_301_system_loopback_fallback_round_trip` saves, reloads and checks the
       flag. Settings stored without the key (older build) load with it off, and their other values
       are kept.
2. **Status warning from `RecorderStatus.game_audio_mode` (331e8a7).** Logic is in `src/lib/gameAudio.ts`,
   the UI in `src/components/GameAudioNotice.tsx`.
   - `system_loopback`, `unknown`, or any mode string this build does not know (fail closed): a
     persistent **warning**, "Game audio includes voice chat". Body, verbatim: "Game audio is being
     recorded from your whole PC, including voice chat. It won't be uploaded unless you allow voice
     uploads."
   - `unavailable`: an **info** notice, "Game audio isn't being recorded". It gives the Windows 10 2004
     requirement, says to turn on the fallback (by its label) in Settings → Audio, and says that this
     records every app's sound, including voice chat, and that the game audio is then uploaded only
     with “Upload voice tracks” on.
   - `null`, absent, or recorder offline: nothing.
   - Where it shows:
     - the Home replay-buffer hero, with an "Audio settings" link;
     - under the fallback toggle;
     - Settings → About → Recorder, which also gets a "Game audio" row: Game only / Whole PC,
       including voice chat / Not recorded (unsupported on this PC) / Not running.
   - **Notice channel (da1e105):** `Core`'s `RecorderObserver::status` raises a warning notice once
     per change into whole-PC capture: a toast, and a native notification while the window is
     hidden. It uses the same title and body as the UI.
     - Tracked state: `game_audio_whole_pc: Mutex<Option<bool>>`. It is kept across recorder
       restarts.
     - A status with no mode, which happens during a restart, changes nothing.
     - `system_loopback` ↔ `unknown` does not repeat the notice.
     - Going through `process_loopback` or `unavailable` and back does repeat it.
     - `unavailable` gets no toast; it is shown in the UI only.
     - The tray is unchanged.
3. **Clip details (d0edcb1).** `mixVoiceNote` is renamed `trackVoiceNote`.
   - A Game track whose `sources` include voice or microphone (`Game (system loopback)`) reads
     "Recorded from the whole PC (may include voice chat)".
   - Mix notes are unchanged. Voice and Mic tracks get no extra note.
4. **Desktop upload-gate tests (403be86), `uploads.rs`.**
   - `sec_301_whole_pc_game_audio_is_never_uploaded_without_opt_in` uses the `FakeMedia` layouts, like
     `sec_201_*`. It checks that:
     - Mix and Game, both `[game, voice]`, are stripped and the upload is refused; the staging file
       is removed;
     - with voice uploads on, the original goes up;
     - stored "game only" metadata is ignored, because the file decides;
     - with an extra Voice track, the upload is still refused;
     - a fallback clip without separate tracks (only `Mix (Game + Voice)`) is refused;
     - a strip that kept the whole-PC Game track is refused (`VOICE_NOT_REMOVED`).
   - `sec_301_system_loopback_file_is_refused_by_the_real_gate` runs end to end on a real file:
     - It writes an MP4 with csl-capture's muxer (`csl_capture::mux::write_mp4`). Its AUs are stamped
       `SourceRoute::SystemLoopback.sources(Game)`. The test asserts the handler names
       `["Mix (Game + Voice)", "Game (system loopback)"]`.
     - It then runs `prepare_for_upload` with `NativeMedia` (the real probe and remux):
       - voice uploads off: refused, no staging file;
       - opted in: the original is uploaded;
       - a process-loopback clip of the same shape is uploaded unchanged.
   - The gate's code path is unchanged. Only the **refusal text** changed, so that it stays true:
     - New `WHOLE_PC_AUDIO_REFUSED`, used when the file has a whole-PC Game track: "This clip was not
       uploaded: its game audio was recorded from your whole PC (game-only capture was unavailable),
       so it may contain voice chat, and "Upload voice tracks" is off. Turn on …".
     - `VOICE_IN_MIX_REFUSED` used to claim that "Voice in the mix" was on. A fallback clip without
       separate tracks cannot be told apart from that case in the file, so the text now says the mix
       "may contain voice chat or your microphone ("Voice in the mix" was on, or game audio was
       recorded from your whole PC)". No fixture, UI code or other area quotes the old text
       (checked with grep).
5. **a11y.**
   - New axe pages: `home-whole-pc` (`?game_audio=system_loopback`) and `settings-audio`
     (`?game_audio=unavailable`). Both are clean.
   - The new `settings-audio` page showed an existing **serious color-contrast** failure: the off
     Voice and Mic sources faded all their controls, text included, to 50% opacity. Fixed:
     - off sources fade only the level meter;
     - disabled sliders fade only the range track, and their value stays `--text-3`;
     - disabled toggles fade only the switch, and their label is `--text-2`.
   - Dev fixtures: `?game_audio=system_loopback|unavailable|unknown` overrides the mode while the
     recorder is connected. It is dev-only and tree-shaken; `check-prod-bundle` passes.
   - Screenshot entries were added: `01b-home-whole-pc` and `13b-settings-audio-unavailable`. The
     PNGs in `docs/screenshots` were not regenerated. I checked the four new states visually in
     ad-hoc captures.

### Files

- New:
  - `apps/desktop/src/lib/gameAudio.ts`
  - `apps/desktop/src/lib/gameAudio.test.ts`
  - `apps/desktop/src/components/GameAudioNotice.tsx`
  - `apps/desktop/src/components/GameAudioNotice.test.tsx`
- Modified:
  - `apps/desktop/src/screens/Settings.tsx`
  - `apps/desktop/src/screens/Settings.test.tsx`
  - `apps/desktop/src/screens/Home.tsx`
  - `apps/desktop/src/screens/ClipViewer.tsx`
  - `apps/desktop/src/lib/format.ts`
  - `apps/desktop/src/lib/format.test.ts`
  - `apps/desktop/src/components/ui.tsx`
  - `apps/desktop/src/components/FirstRun.tsx`
  - `apps/desktop/src/dev/fixtureTransport.ts`
  - `apps/desktop/src/styles/components.css`
  - `apps/desktop/src/styles/screens.css`
  - `apps/desktop/scripts/a11y.mjs`
  - `apps/desktop/scripts/screenshots.mjs`
  - `apps/desktop/src-tauri/src/core.rs`
  - `apps/desktop/src-tauri/src/uploads.rs`
  - `apps/desktop/src-tauri/src/settings_store.rs`

### Tests performed

```
pnpm install            Done in 501ms using pnpm v10.28.0
pnpm typecheck          (no errors)
pnpm lint               All matched files use Prettier code style! (eslint --max-warnings 0 clean)
pnpm test               Test Files  21 passed (21) / Tests  362 passed (362)
pnpm build              OK: no dev fixture data in the production bundle.
pnpm a11y               home-whole-pc 28 rules passed, 0 serious/critical, 0 minor
                        settings-audio 28 rules passed, 0 serious/critical, 0 minor
                        (all 12 pages 0 serious/critical) OK: no serious or critical axe violations.
cargo fmt --check       ok
cargo clippy --all-targets -- -D warnings   Finished (no warnings)
cargo test              test result: ok. 82 passed; 0 failed   (lib)
                        test result: ok. 2 passed; 0 failed    (fixtures_up_to_date)
  incl. core::tests::sec_301_whole_pc_game_audio_is_announced_once_per_change ... ok
        settings_store::tests::sec_301_system_loopback_fallback_round_trip ... ok
        uploads::tests::sec_301_whole_pc_game_audio_is_never_uploaded_without_opt_in ... ok
        uploads::tests::sec_301_system_loopback_file_is_refused_by_the_real_gate ... ok
        uploads::tests::sec_201_voice_in_the_mix_is_never_uploaded_without_opt_in ... ok
bash .github/scripts/check-updater-config.sh   updater config OK (plugin not linked: inert; endpoints https)
```

### Outstanding issues

1. **Unknown settings fields are dropped by the Rust store.** The UI sends every field back.
   `SettingsStore` deserialises into the typed `AppSettings`, so a key that only a newer build knows
   is dropped when an older build saves. Fields added with `#[serde(default)]`, like this one, are
   fine. Keeping unknown keys would need a contract change (e.g. `#[serde(flatten)] extra`) and an
   ADR. Not needed for SEC-301.
2. The `unavailable` notice gives Windows 10 2004 as the requirement. `unavailable` is also reported
   for `E_NOTIMPL`/`REGDB_E_CLASSNOTREG` on a supported build. The sentence states a requirement; it
   does not claim the player's Windows is too old.
3. The whole-PC warning text exists twice: in Rust (`core.rs`, for the notice) and in TS
   (`gameAudio.ts`, for the UI). Tests pin both. Change them together.
4. Not verified on Windows hardware: the native notification while hidden, and the end-to-end
   fallback.

### Dependencies on other agents

- **Lead:**
  - Mark T2.24 / SEC-301 (desktop) as done.
  - The new desktop tests can be cited in the round-3 traceability table.
  - **Windows checklist step 33/34 additions:** with the fallback on and forced, check that:
    - the Home and Settings warning shows;
    - one toast or native notification appears, and none after a recorder restart;
    - auto-upload of the clip is refused with the "recorded from your whole PC" message;
    - the clip details show "Recorded from the whole PC (may include voice chat)" on the Game track.
  - With the fallback off: check the info notice.
- **Agent 11 (privacy inventory):** row 13 can now cite the opt-in setting text and the persistent
  warning.
- **Agent 09 (admin):** nothing new. SEC-306 (Game `sources` badge) is theirs, as already listed.

### Recommended next steps

1. Regenerate `docs/screenshots` (`pnpm screenshots`) on a machine with the reference fonts. The two
   new entries are already defined.
2. Run the Windows checklist items above on a pre-19041 VM.

## 2026-12-07 — T2.28: SEC-315 (upload owner), SEC-310 (brand copy destination), SEC-304(b) desktop part

Base: `853988c`. Commits: `6e63b16` (SEC-315), `0433a05` (SEC-310), `c98fe33` (SEC-304(b)).
csl-uploader was not touched (Agent 06 is changing `UrlPolicy::for_api` in parallel).

### Tasks completed

1. **SEC-315 (a): no adoption in one click (`6e63b16`).**
   - `UploadService::upload` (Resume/Retry, `upload_clip`) now refuses a queued entry with no owner
     record (`owner_unknown_error`, `validation_failed`). Before, it set `owner` to whoever was
     signed in.
   - New desktop command `adopt_upload { id, user_id }` → `UploadService::adopt`. It runs
     `require_account`, refuses if `user_id` is not the confirmed account ("The signed-in account
     changed…"), refuses if the entry has another owner (`other_account`) or is not queued
     (`not_found`), then records the owner and resumes through `upload` (which re-checks the
     account and re-prepares when needed). Registered in `build.rs`, `lib.rs`,
     `capabilities/main.json` (`allow-adopt-upload`) and the generated permission file.
   - UI: `src/components/AdoptUploadDialog.tsx`. Title "Confirm the account"; text "This upload
     was queued before accounts were tracked. Upload it to **<display name>**?"; the clip title; a
     note to choose Not now and cancel if it is someone else's clip; buttons "Not now" and
     "Upload to <display name>". The name comes from `get_me`, re-read when the dialog opens.
     The confirm button is disabled until it is known. The call sends that account's `user_id`.
   - Resume and Retry in Uploads, and the Upload button in the clip viewer, open the dialog for an
     `owner_unknown` item instead of calling `upload_clip`. The Library bulk upload gets the core's
     error message, which points to Uploads.
   - `account_note` now reports `owner_unknown` for every ownerless entry, not only held ones. A
     legacy entry the player had paused was shown with no note before. The label is now "Confirm
     account", and the message says Resume asks for the account.
   - Fixture transport (dev only): `?legacy_upload=1` marks the paused fixture clip as
     `owner_unknown`. `upload_clip` refuses it and `adopt_upload` accepts only `me.user_id`.
2. **SEC-315 (b): `upload_local` lives only while queued (`6e63b16`).**
   - `LocalDbStateStore::remove` deletes the owner record in the same blocking step as the queue
     row. The uploader calls it on every exit from the queue: player cancel (`cancel_upload`),
     finished (`finish_ok`, also when the server already has the clip), the cancels in
     `account_deleted` and in a re-preparation. No crash window is left between the two deletes.
   - The record is kept while a new copy of the same clip is being prepared. That record already
     belongs to the new entry. The `preparing` set is now an `Arc` shared by the service and the
     store, and it is held during the delete.
   - Start-up: finished or unreadable rows drop their record too. A one-time sweep (KV marker
     `upload_local_sweep`) deletes the records that older builds left for library clips that are
     not queued.
   - The clip-delete path (`forget`) is unchanged.
3. **SEC-310 (`0433a05`).** `vite.config.ts` now has `writeBrandArt(base, rel, bytes)`, which the
   plugin calls for every file:
   - Every folder from the app folder down to `public/brand/<name>` must be a real directory, checked
     with `lstat`. A symlink fails the build; Node reports a Windows junction as a symlink.
   - The destination is checked with `lstat`. A symlink is removed (the link itself, not its target).
     So is a regular file, which may be a hard link. Anything else (a folder, a FIFO) fails the build.
   - The file is then created with `flag: 'wx'` (`O_CREAT|O_EXCL`). This never follows a link and
     fails if something reappears at the path in between.
   - Absolute paths and `..` are refused.
4. **SEC-304(b), desktop part (`c98fe33`).** `url_policy.rs`:
   - `host_allowed` takes the `CSL_UPLOAD_HOSTS` value. When it holds at least one entry, thumbnail
     URLs are allowed only on the API host and the listed hosts, and the `*.r2.cloudflarestorage.com`
     wildcard is not consulted.
   - When it is empty, the old behaviour stays.
   - A bare `.` entry is ignored. It would otherwise allow every host name that ends in a dot.
   - `log_upload_hosts()`, called in `lib.rs::setup`, logs a `warn` in release builds when the list
     is empty. It logs `info` with the hosts when the list is set, and `debug` in debug builds.
   - `uploader_policy` is now `uploader_policy_with(api_base, list)`, so the part-URL policy has the
     same inputs. Whether it drops the wildcard is up to Agent 06's `for_api`.

### Files created / modified

- Created:
  - `apps/desktop/src/components/AdoptUploadDialog.tsx`
  - `apps/desktop/src-tauri/permissions/autogenerated/adopt_upload.toml`
- Modified (Rust):
  - `apps/desktop/src-tauri/src/uploads.rs`
  - `apps/desktop/src-tauri/src/commands.rs`
  - `apps/desktop/src-tauri/src/core.rs`
  - `apps/desktop/src-tauri/src/lib.rs`
  - `apps/desktop/src-tauri/src/url_policy.rs`
  - `apps/desktop/src-tauri/build.rs`
  - `apps/desktop/src-tauri/capabilities/main.json`
- Modified (frontend):
  - `apps/desktop/src/lib/api.ts`
  - `apps/desktop/src/lib/uploadIssue.ts`
  - `apps/desktop/src/lib/uploadIssue.test.ts`
  - `apps/desktop/src/dev/fixtureTransport.ts`
  - `apps/desktop/src/screens/Uploads.tsx`
  - `apps/desktop/src/screens/Uploads.test.tsx`
  - `apps/desktop/src/screens/ClipViewer.tsx`
  - `apps/desktop/src/styles/components.css`
  - `apps/desktop/scripts/a11y.mjs`
  - `apps/desktop/vite.config.ts`
  - `apps/desktop/src/components/brand/brandAssets.node.test.ts`

### Tests

New tests:
- Rust:
  - `sec_315_upload_of_an_older_build_needs_the_players_confirmation`: Resume refused; confirmation
    for a signed-out account refused; confirmation by B uploads into B; A can then neither resume
    nor adopt it; not queued gives `not_found`; no part sent.
  - `sec_315_owner_record_ends_with_the_upload`: the record is removed on cancel, on finish
    (duplicate) and on account deletion. The other account's record stays, held.
  - `sec_315_startup_forgets_records_of_uploads_that_ended`: the finished row and an orphan of an
    older build are removed. A queued entry keeps its record. The `preparing` guard works.
  - The SEC-303 test now also asserts that the owner survives a re-preparation.
  - `sec_304_listed_hosts_replace_the_r2_wildcard` and
    `sec_304_without_a_list_r2_stays_allowed_and_release_builds_warn`.
  - `sec_304_uploader_policy_with_a_list_matches_the_thumbnail_check` is `#[ignore]` until Agent
    06's change lands. Run with `--ignored` today, it fails as expected on
    `attacker.r2.cloudflarestorage.com`.
  - The two existing SEC-211 storage tests now pass an explicit empty list, so they hold whatever
    the build sets.
- UI:
  - Uploads: the dialog opens, "Not now" leaves the upload paused, a plain Resume and a wrong-account
    confirmation are refused, and "Upload to vexa" resumes it.
  - Clip viewer: Resume opens the dialog.
  - New a11y page `uploads-adopt` with the dialog open.
- SEC-310: five new cases in `brandAssets.node.test.ts`: symlink, dangling symlink, hard link,
  linked folder, folder or escape paths, plus a name check.

Results:

```
cd apps/desktop && pnpm install        Done in 2.2s using pnpm v10.28.0
pnpm typecheck                         tsc -b --noEmit (no errors)
pnpm lint                              eslint 0 warnings; All matched files use Prettier code style!
pnpm test                              Test Files  21 passed (21)   Tests  370 passed (370)
pnpm build                             OK: no dev fixture data in the production bundle.
                                       (run twice: the second build replaces the existing public/brand copies)
pnpm a11y                              13 pages; uploads-adopt 30 rules passed, 0 serious/critical, 0 minor
                                       OK: no serious or critical axe violations.
cd src-tauri && cargo fmt --check      clean
cargo clippy --all-targets -- -D warnings   Finished `dev` profile ... (no warnings)
cargo test                             lib: ok. 87 passed; 0 failed; 1 ignored
                                       fixtures_up_to_date: ok. 2 passed; 0 failed
CSL_UPLOAD_HOSTS=acc123.r2.cloudflarestorage.com cargo test --lib url_policy
                                       ok. 6 passed; 0 failed; 1 ignored
cargo test -p csl-integration-tests --test security_round3
                                       ok. 14 passed; 0 failed; 2 ignored
  -- --ignored                         0 passed; 2 failed (see below)
```

The ignored pins and why they still fail (the test file was not edited):
- `sec3_304_storage_urls_are_pinned_to_our_r2_account`: it fails first on
  `crates/csl-uploader/src/url_policy.rs` (Agent 06, in progress). It will keep failing on the
  desktop file too, because the pin looks for the text `host.ends_with(R2_SUFFIX)` anywhere. As this
  task asks, that check remains in the empty-list fallback, so the pin cannot pass while beta builds
  without `CSL_UPLOAD_HOSTS` are supported.
- `sec3_310_brand_copy_never_writes_through_a_destination_link`: it fails on
  `apps/desktop/vite.config.ts`. The pin only scans the body of `function cslBrandAssets`, and the
  `lstatSync`/`unlinkSync` logic is in the exported `writeBrandArt`, which that body calls; it is
  exported so it can be unit-tested. The admin config (Agent 09) is also still unfixed, so the pin
  would fail there next.

### Outstanding issues

1. A cancel of an upload that is **running** removes the record when the run stops, not on the
   click, because the uploader defers `discard`. If the app dies first, the queue row also remains,
   so the two stay consistent.
2. The orphan sweep runs once. New orphans should not appear, because the record and the queue row
   are now deleted together.
3. The Library bulk "Upload" on a legacy item gets an error toast pointing to Uploads. It does not
   open the dialog, which is per clip.
4. The thumbnail host rules and csl-uploader's part rules are still two implementations
   (Info in the round-3 review).
5. Not run on Windows: the junction case of `writeBrandArt` is covered by Node's `lstat` semantics,
   not tested here.

### Dependencies on other agents

- **Agent 06:** `UrlPolicy::for_api` should drop the R2 wildcard when the extra list is non-empty.
  Please also ignore a bare `.` entry, as the desktop does. When that lands, un-ignore
  `url_policy::tests::sec_304_uploader_policy_with_a_list_matches_the_thumbnail_check` in
  `apps/desktop/src-tauri/src/url_policy.rs` (Agent 07 can do it).
- **Agent 11 (pins):**
  - `sec3_310`: also accept the checks in `writeBrandArt`. For example, scan the whole file for
    `lstatSync(dest)` plus `flag: 'wx'`, or scan the body of the function the plugin calls.
  - `sec3_304`: the desktop keeps the wildcard **only** when no list is compiled in. Suggested pin:
    both `sec_304_*` desktop tests exist and `hosts_pinned` gates the `R2_SUFFIX` branch. Or
    require release builds to set the variable (see Agent 13).
  - SEC-315 can be re-verified with the three `sec_315_*` tests.
- **Agent 09:** apply the same destination hardening to `apps/admin/vite.config.ts`. It can copy
  `writeBrandArt`.
- **Agent 13 (`docs/release/upload-hosts.md`, not edited by me):**
  - Section "SEC-304 residual": the sentence "the wildcard stays in the allow-list regardless of
    `CSL_UPLOAD_HOSTS`" is no longer true for the desktop's thumbnail check. With a non-empty list,
    the desktop accepts only the API host and the listed hosts. Part URLs follow once csl-uploader's
    `for_api` does the same.
  - The first list should say that `*.r2.cloudflarestorage.com` applies **only when the variable is
    empty**.
  - "Release workflow wiring": add that a release build without the variable logs a start-up
    warning ("CSL_UPLOAD_HOSTS was empty at build time…").
  - Consider making `Check CSL_UPLOAD_HOSTS` fail non-beta release tags.
- **Lead / Agent 08 (API.md):** document the desktop command `adopt_upload { id: ClipId, user_id:
  UserId } -> null` (SEC-315) next to `pause_upload`.

### Recommended next steps

1. After Agent 06's `for_api` change: un-ignore the parity test, then re-run both `sec3_304` halves.
2. Agent 11: update the two pins as above, then un-ignore them once admin (SEC-310) and the uploader
   (SEC-304(b)) are fixed.
3. Pilot: set `CSL_UPLOAD_HOSTS` to `<account_id>.r2.cloudflarestorage.com` in the release
   variables. The log line `uploads limited to the API host and these hosts` confirms it in the app
   log.

### Update after merging the lead's 94582bf (T2.29 uploader changes)

This update replaces the parts of this section above that depended on Agent 06's change.

- **Merge.** Merge commit `6a69ca6`, with no conflicts. The lead's `owner` literals in `uploads.rs`
  are kept. The start-up one now carries the owner from the desktop record instead of `None`.
- **One host rule set (`4ce1c85`).**
  - `check_upload_url` (thumbnails) now delegates to csl-uploader's policy through `storage_policy` =
    `UrlPolicy::for_api(api_base, upload_hosts(list))`. The desktop's own host matching and
    `R2_SUFFIX` are gone, which closes the round-3 Info item "two implementations of the same host
    rules".
  - `upload_hosts` drops a bare `.` before the list reaches csl-uploader, so thumbnails and parts
    treat it the same way.
  - `log_upload_hosts(api_base)` warns in release builds when `uploader_policy(..).uses_r2_wildcard()`
    is true. `lib.rs` calls it only when an API is configured.
  - The parity test `sec_304_uploader_policy_with_a_list_matches_the_thumbnail_check` is
    **un-ignored** and passes.
- **Owner passed to the uploader (`4ce1c85`).** `enqueue_new` uses `enqueue_for(prepared,
  Some(account))`, and `account_confirmed` uses `auth_restored_for(Some(&account))`. The desktop
  gate stays, for defence in depth.
  - Effect: an adopted legacy upload that is resumed without re-preparation keeps the uploader-side
    owner `None`. If it fails for lack of a session, it is not re-queued automatically after
    sign-in. The player retries it by hand. This fails closed.
- **Tests after the merge:**

```
cd src-tauri && cargo fmt --check                  clean
cargo clippy --all-targets -- -D warnings          Finished `dev` profile (no warnings)
cargo test                                         lib: ok. 88 passed; 0 failed; 0 ignored
                                                   fixtures_up_to_date: ok. 2 passed
CSL_UPLOAD_HOSTS=acc123.r2.cloudflarestorage.com cargo test --lib url_policy
                                                   ok. 7 passed; 0 failed; 0 ignored
pnpm install / typecheck / lint                    ok; All matched files use Prettier code style!
pnpm test                                          Test Files 21 passed (21)  Tests 370 passed (370)
pnpm build                                         OK: no dev fixture data in the production bundle.
pnpm a11y                                          OK: no serious or critical axe violations. (13 pages)
cargo test -p csl-integration-tests --test security_round3
                                                   ok. 14 passed; 0 failed; 2 ignored
  -- --ignored                                     0 passed; 2 failed
```

- **Ignored pins, after the merge:**
  - `sec3_304`: the **desktop half now passes**. `url_policy.rs` no longer has any R2 rule of its
    own. The pin still fails on `crates/csl-uploader/src/url_policy.rs`, because its text check finds
    `host.ends_with(R2_SUFFIX)` in the line `self.r2_wildcard && host.ends_with(R2_SUFFIX)`. That
    branch is the empty-list default the task keeps, so the pin needs a semantic update (Agent 11).
  - `sec3_310`: it fails on both vite configs for the same reason. Admin (`cdc8198`) and desktop both
    do the destination checks in a `writeBrandArt` helper, which the pin does not scan. The code is
    fixed in both apps; the pin needs updating (Agent 11).
- **Dependencies, revised:**
  - Agent 06 and Agent 09: nothing left for T2.28.
  - Agent 13: `docs/release/upload-hosts.md` (from the lead's merge) already says that a list replaces
    the wildcard in both policies. Still to add: the first bullet list should say
    `*.r2.cloudflarestorage.com` applies **only when the variable is empty**, and that a release
    build without it logs a start-up warning.
  - Agent 11 and the lead/Agent 08 (`adopt_upload` in API.md): as above.

## 2026-12-07 — T2.38: P-H4 encode latency histogram (contract mirror, dev sample, About row)

Base `cfccdec` (lead T2.32 integration). Additive mirror of the T2.32 field
`RecorderStatus.encode_latency_histogram` (ADR-0011); no breaking change.

### Tasks completed
1. **Contract mirror.** `src/lib/contracts.ts`: new `LatencyHistogram { p50_us, p95_us, p99_us,
   max_us, samples }` and `RecorderStatus.encode_latency_histogram?: LatencyHistogram | null`, with
   the window/precision/invariant notes from `recorder.rs`. `src/test/contractSchemas.ts`: the
   recorder schema is now a named `recorderStatusS` (plus `recorderState`, `gameAudioMode`,
   `audioSourceStatusS`, `latencyHistogramS`); `appStatus.recorder` uses it, so the shape is
   unchanged apart from `encode_latency_histogram: opt(nullable(latencyHistogramS))`.
   `contracts.test.ts` gains compile-time `Same<>` checks for all five.
2. **Golden drift test.** `recorder/` golden files were previously all "not mirrored", so the new
   `recorder/status_encode_latency_histogram.json` would never have been validated. The desktop
   does mirror `RecorderStatus` (inside `AppStatus`), so `goldenContracts.node.test.ts` now
   validates `recorder/status_*`, `recorder/latency_histogram`, `recorder/audio_source_status`,
   `recorder/game_audio_mode_*` and `recorder/state_*` against the strict schemas (14 files); the
   rest of `recorder/` (IPC envelopes) stays not mirrored. The base also failed the
   classification test on the ten new staff-only `api/file_audio_check_*` fixtures from T2.32; they
   are now listed as "staff API: apps/admin only (SEC-305)".
3. **Dev sample.** `src-tauri/fixtures/samples.rs` `status_live()` now carries
   `LatencyHistogram { p50_us: 1_790, p95_us: 3_120, p99_us: 4_010, max_us: 7_350, samples: 1_437 }`
   (right-skewed around the 1.85 ms mean, ~10 s at 143.8 fps). `pnpm fixtures` regenerated
   `src/lib/__fixtures__/app_status.live.json` (only that file changed). The production-bundle
   check still passes.
4. **UI.** Settings → About → Recorder: an "Encode latency" row after "Game audio", e.g.
   `p50 1.8 ms · p95 3.1 ms · p99 4.0 ms` (tabular figures). It shows "—" when the field is absent,
   when the recorder is disconnected (a stale status is not shown, same rule as Game audio), or
   when the values break the contract invariants (`samples >= 1`, ordered percentiles; the
   contract says to show those as unavailable). Technical details only; nothing new elsewhere and
   no new polling (the row reads the pushed `app://status`).
   - Formatters in `src/lib/format.ts`: `formatLatencyUs(us)` rounds to integer tenths first (no
     `toFixed` binary-rounding surprises), and a non-zero value below 0.05 ms reads `<0.1 ms`;
     `formatLatencyHistogram(h)` builds the row text.

### Files modified
- `apps/desktop/src/lib/contracts.ts`, `apps/desktop/src/test/contractSchemas.ts`,
  `apps/desktop/src/lib/contracts.test.ts`, `apps/desktop/src/lib/goldenContracts.node.test.ts`
- `apps/desktop/src-tauri/fixtures/samples.rs`, `apps/desktop/src/lib/__fixtures__/app_status.live.json`
- `apps/desktop/src/lib/format.ts`, `apps/desktop/src/lib/format.test.ts`
- `apps/desktop/src/screens/Settings.tsx`, `apps/desktop/src/screens/Settings.test.tsx`

### Tests
New: `format.test.ts` "encode latency (P-H4)" (4 tests: ms rounding incl. `1_050 → 1.1`,
`49 → <0.1`; row text; absent; each invariant break, negative and NaN) and `Settings.test.tsx`
"shows encode latency percentiles in the About recorder details" (live fixture row text, then
"—" for an omitted field and for a disconnected recorder, then back).
```
pnpm install --frozen-lockfile    Done
pnpm typecheck                    tsc -b --noEmit (clean)
pnpm lint                         All matched files use Prettier code style! (eslint 0 warnings)
pnpm test                         Test Files 21 passed (21)  Tests 389 passed (389)
  goldenContracts.node.test.ts    Tests 171 passed (171), incl.
                                  recorder/status_encode_latency_histogram.json matches the TypeScript contract
pnpm build                        OK: no dev fixture data in the production bundle.
pnpm a11y                         OK: no serious or critical axe violations. (settings-about: 25 rules passed)
src-tauri: cargo fmt --check      clean
cargo clippy --all-targets -- -D warnings   Finished `dev` profile (no warnings)
cargo test                        lib: ok. 88 passed; fixtures_up_to_date: ok. 2 passed
```

### Commits
| Commit | Summary |
|---|---|
| 353dc09 | desktop: mirror RecorderStatus.encode_latency_histogram (P-H4) |
| 4b1e1cb | desktop: show encode latency percentiles in About recorder details |

### Outstanding issues
- The row shows "—" in real use until Agent 02 wires the P-H4 ring in `csl-capture` (today the
  engine sends `None`).

### Dependencies on other agents
- Agent 02: populate `encode_latency_histogram` in the engine's `status()` (T2.32 report steps).
- Agent 09 (admin): the `file_audio_check_*` golden fixtures are classified as admin-only on the
  desktop side; the admin mirror is theirs.

### Recommended next steps
- Once Agent 02 reports real values, Agent 10 can cross-check the About row against the perf
  tool's p95/p99 for BENCHMARKS H4.

## 2026-12-07 — T2.49: D17-09 rotated tokens survive a credential-store failure; 408 refresh handling

### Tasks completed
- **Bug fixed (D17-09).** `Auth::set_tokens` used to return an error and keep the old refresh
  token in memory when the OS credential store write failed; the next refresh then presented the
  spent token (reuse, the whole family revoked, signed out everywhere). Now a pair received
  from the server replaces the in-memory pair unconditionally (`set_tokens` is infallible):
  - the failure is logged with the store's error only (never a token value): `warn` on the
    first failure, `debug` while it keeps failing;
  - the spent token still in the store is removed (`clear`), so a restart cannot present it
    (a restart then simply needs a new sign-in instead of tripping reuse detection);
  - `Auth::subscribe_unsaved()` (watch channel) flips to `true`; the core shows one warning
    toast per failure episode, "Couldn't save your sign-in" / "You're still signed in, but
    Windows couldn't store your sign-in. CSL Capture keeps trying; if it can't, you may need to
    sign in again after restarting." (`core::sign_in_not_saved_notice`, delivered through the
    round gate like other non-urgent notices);
  - the write is retried on the next token request at least `PERSIST_RETRY` (30 s) later, and
    on every rotation; success logs at `info` and resets the state; sign-out resets it.
  - The device-code sign-in (also single use) now completes when the store fails, with the
    same warning, instead of reporting `Failed` and losing the issued pair.
  - `AuthError::Store` is gone (no longer produced).
- **408 / transient refresh failures.** Transport errors, 408, 425, 429 and 5xx from
  `POST /v1/auth/refresh` are transient (`AuthError::is_transient`, same set as the uploader's
  retry set): no sign-out, and **no automatic retry with the same token**, because a 408 (the
  server's `TimeoutLayer`) or a lost response may follow a committed rotation, and under today's
  server rules the same token again is reuse. The failure is stored as a 5 s backoff
  (`REFRESH_BACKOFF`): every caller queued on the single flight, and every caller within the
  backoff, gets the same error without a new request; a still valid access token (inside the
  60 s refresh margin) keeps being handed out meanwhile. The next token request after the
  backoff decides whether to refresh again. Documented in the `auth.rs` module docs; ADR-0017's
  retry window will change this (an immediate same-token retry becomes safe).
  - Bug found on the way: the uploader's token provider mapped any non-transport refresh
    failure (503, 429, …) to `BackendError::Auth`, which pauses items as "sign in again". It now
    maps transient statuses to a retryable `BackendError::api(status, …)` (`uploader_error`).
- **Single flight.** Already enforced: the session mutex is held for the whole refresh, and the
  existing test covered 8 concurrent successful callers. Missing was the failure case (queued
  callers would each have sent their own refresh with the same token after a failure); now
  covered by the backoff and a test. Also, `authed()` now invalidates the access token only if
  it is still the one that got the 401 (`invalidate_access_if`), so a concurrent 401 cannot
  discard a token another caller just refreshed and force a second rotation.

### Files modified
- `apps/desktop/src-tauri/src/auth.rs` — fix, backoff, `is_transient`, `uploader_error`,
  `invalidate_access_if`, module docs; FakeApi gained reuse detection, a configurable refresh
  status (optionally committing first) and `me` bearer recording; 5 new tests.
- `apps/desktop/src-tauri/src/core.rs` — `sign_in_not_saved_notice`, subscription to
  `subscribe_unsaved`, 1 new test.
- `apps/desktop/src-tauri/src/token_store.rs` — test-only `FlakyStore` (shared state, writes can
  fail).
- `apps/desktop/src/components/Toaster.test.tsx` — the warning arrives over
  `app://notification` and renders as a warning toast.

### Tests performed
New Rust tests: `store_failure_after_rotation_keeps_the_new_tokens` (new access token used for
the next request, next refresh presents R1 not R0, fake server's reuse detection never fires,
warning reported once, store cleared, throttled retry then success, captured logs at TRACE
contain no token value), `device_sign_in_completes_when_the_store_fails`,
`refresh_408_is_transient_and_not_retried_with_the_same_token` (8 concurrent callers → 1
request, no request during backoff, uploader maps 408 to retryable/non-auth, valid access token
used meanwhile, refresh again after the backoff), `refresh_408_after_a_committed_rotation_is_
reuse_on_the_next_refresh` (documents today's limit), `concurrent_callers_share_a_failed_refresh`
(503 and transport), `core::unsaved_sign_in_is_reported_as_a_warning`.
```
src-tauri: cargo fmt --check                        clean
cargo clippy --all-targets -- -D warnings           Finished `dev` profile (no warnings)
cargo test                                          lib: ok. 94 passed; 0 failed
                                                    fixtures_up_to_date: ok. 2 passed
pnpm install --frozen-lockfile                      Done
pnpm typecheck                                      tsc -b --noEmit (clean)
pnpm lint                                           exit 0; All matched files use Prettier code style!
pnpm test                                           Test Files 21 passed (21)  Tests 390 passed (390)
pnpm build                                          OK: no dev fixture data in the production bundle.
```

### Commits
| Commit | Summary |
|---|---|
| 0dfc058 | desktop: keep rotated tokens when the credential store fails (D17-09) |
| 11d1f8a | desktop: test the sign-in-not-saved warning toast |

### Outstanding issues
- A 408 (or lost response) after a committed rotation still ends in reuse on the next refresh
  (test `refresh_408_after_a_committed_rotation_is_reuse_on_the_next_refresh`). Only the
  ADR-0017 retry window fixes that; the client side then needs: retry once immediately with the
  same token within the window, keep the 5 s shared backoff for everything else.
- If the credential store stays broken, the session lasts only as long as the process.
- The `keyring` error text is logged as is; it carries no secret, but it is OS text.
- Not run: `cargo check --target x86_64-pc-windows-msvc` for the desktop crate (not in the
  task's verification list; the Windows-only `CredentialManagerStore` was not changed).

### Dependencies on other agents
- Agent 09 (admin): RC-10 asks for 408 in its refresh retry set too; the same caution applies
  (no same-token retry before ADR-0017 ships).
- Lead/API: when the ADR-0017 window lands, tell Agent 07 the grace period G so the client can
  retry within it.

### Recommended next steps
- After ADR-0017 is implemented: one immediate same-token retry on 408/transport/5xx inside
  the window, with a test against the server's real behaviour.
- Consider a persistent status flag (not only a toast) for "sign-in not saved" if the lead wants
  it on the Account screen; that needs an `AppStatus` field in `csl-contracts` (ADR).

## 2026-12-07 — T2.67: F-81 crash folder, P-H6 replay-cap sizing guidance

### Tasks completed
- **F-81.** `FolderKind::Crashes` (wire `"crashes"`) in `contracts_ext.rs`. The desktop crate
  already depends on `csl-capture`, so the path comes from `csl_capture::crash::crash_dir()`. That
  is the folder the recorder's panic hook, minidump handler and WER `DumpFolder` share
  (`%LOCALAPPDATA%\CSL Capture\crashes`). The recorder is spawned without `env_clear`, so both
  processes resolve it from the same environment. `open_folder` now goes through a pure
  `folder_dir(kind, paths, settings)`. Its safety rules have not changed: the UI can only send a
  `FolderKind` enum value, never a path, and an unknown value fails to deserialize. The folder is
  created lazily with `create_dir_all`, the same as the other kinds.
  `AppInfo.crash_dir` (desktop-local wire type) carries the path for display.
  UI changes:
  - Settings → About → Recorder: an "Open crash folder" button next to the crash count.
  - Settings → About → Folders: a new "Crash reports" row with the path.
  - Home: when the recorder is restarting, an "Open crash folder" button under the "The recorder
    stopped unexpectedly…" text.
  - The tooltips say "Crash reports and dumps stay on this PC".
- **P-H6.** The flat estimate (`estimateBufferBytes`) is replaced by `src/lib/replayEstimate.ts`:
  - MEASURED: resident = payload × 1.06 (low) … × 1.09 (high), from BENCHMARKS.md §1 "Replay
    ring" (line 49 and the RSS column, lines 45-47).
  - SETTING: CBR uses `kbps`. VBR uses `target_kbps` for the low figure and `max_kbps` for the
    high figure, the same way `DEFAULT_REPLAY_MEMORY_MB` is sized in csl-contracts.
  - ESTIMATE (labelled in the UI as "an estimate, not a measurement"): the CQP bitrate is
    width × height × fps × a fixed bits-per-pixel figure, anchored at 40 Mbps for 1080p60 at
    QP 20. 40 Mbps was the old flat figure, and QP 20 is the UI's default when switching to CQP.
    This is linear in fps, so it errs high at high frame rates. For a ceiling that is the safe
    side, because the ring evicts at the cap and does not reserve memory. With Native
    resolution, the estimate uses the recorder's reported capture size when it is connected.
    Otherwise it assumes 1080p and says so. A QP other than 20 gets a "needs more / needs less"
    note. No QP scaling factor was invented.
  - Payload seconds = buffer length + one keyframe interval (the GOP kept for snapping, as in the
    `DEFAULT_REPLAY_MEMORY_MB` comment). Audio is the bitrate × 4 tracks when separate tracks are
    on.
  - Suggested limit = the high figure rounded up to the 256 MiB slider step, clamped to 256..16384.
  UI changes:
  - The Memory limit description shows the low–high range and explains the method.
  - If the limit is too low, a warning names the suggested limit and a "Use <X>" button applies
    it.
  - A sizing-guide table for the chosen buffer length lists 1080p60 / 1440p144 / 4K60 with the
    estimated bitrate, the memory needed and the suggested limit. At the default 2:30 buffer:
    1080p60 = 40 Mbps / 797 MB / 1.0 GB, 1440p144 = 170.7 Mbps / 3.3 GB / 3.5 GB, 4K60 =
    160 Mbps / 3.1 GB / 3.3 GB. A note under the table says these are CQP estimates, that
    CBR/VBR memory follows the set bitrate, and that the limit is a ceiling.
  - The slider maximum was raised from 8192 to the validated 16384 MiB, so the suggestions for
    long 4K buffers can be reached.
- The a11y smoke check gained `settings-replay` and `home-crashed`.

### Files
- Modified:
  - `apps/desktop/src-tauri/src/contracts_ext.rs` (`FolderKind::Crashes`, `AppInfo.crash_dir`)
  - `apps/desktop/src-tauri/src/commands.rs` (`folder_dir`, 3 unit tests)
  - `apps/desktop/src-tauri/fixtures/samples.rs`
  - `apps/desktop/src/lib/__fixtures__/app_info.json` (regenerated with `pnpm fixtures`)
  - `apps/desktop/src/lib/contracts.ts`
  - `apps/desktop/src/test/contractSchemas.ts`
  - `apps/desktop/src/screens/Settings.tsx`
  - `apps/desktop/src/screens/Home.tsx`
  - `apps/desktop/src/screens/Settings.test.tsx`
  - `apps/desktop/src/styles/screens.css`
  - `apps/desktop/scripts/a11y.mjs`
- Created:
  - `apps/desktop/src/lib/replayEstimate.ts`
  - `apps/desktop/src/lib/replayEstimate.test.ts` (9 tests)
  - `apps/desktop/src/screens/Home.test.tsx` (2 tests)
- Wire types: `FolderKind` and `AppInfo` are desktop-local and not in the golden set
  (`tests/integration/fixtures/contracts`), so `NOT_MIRRORED` is unchanged. The local fixture,
  sample and schema were updated together, and `fixtures_up_to_date` passes.

### Tests
```
src-tauri: cargo fmt --check                        clean
cargo clippy --all-targets -- -D warnings           Finished `dev` profile (no warnings)
cargo test                                          lib: ok. 97 passed; 0 failed (was 94)
                                                    fixtures_up_to_date: ok. 2 passed
pnpm install --frozen-lockfile                      Done
pnpm typecheck                                      tsc -b --noEmit (clean)
pnpm lint                                           exit 0; All matched files use Prettier code style!
pnpm test                                           Test Files 23 passed (23)  Tests 405 passed (405) (was 21 / 390)
pnpm build                                          OK: no dev fixture data in the production bundle.
pnpm a11y                                           15 pages, OK: no serious or critical axe violations
```
New Rust tests:
- `commands::tests::crash_folder_resolves_like_the_recorder`
- `commands::tests::every_kind_maps_to_a_fixed_app_folder`
- `commands::tests::folder_kind_wire_names_are_fixed` (also checks that a path string is
  rejected)

New vitest tests:
- the estimate arithmetic (CBR, VBR, CQP scaling, Native capture vs assumed, audio tracks, cap
  rounding and clamps, presets, buffer length)
- the About crash-folder action
- the replay estimate copy and the guide rows
- the "Use 1.5 GB" action
- the CQP Native 1080p-assumed copy
- the Home crash-folder button: shown when restarting, absent when live or disconnected

The screens were also checked visually in fixture mode: Settings → Replay with CQP,
Settings → About, and the Home `crashed` scenario.

### Commits
| Commit | Summary |
|---|---|
| 0db6056 | desktop: open the recorder crash folder from Settings and the restart notice (F-81) |
| e0b0bf7 | desktop: size the replay memory limit with measured overhead and per-profile guidance (P-H6) |

### Outstanding issues
- No real CQP bitrate has been measured, and none of these profiles has been measured on Windows.
  The CQP figures and the guide table are estimates until the Windows run exists.
- The 1.06-1.09× overhead comes from a synthetic Linux ring benchmark (60 Mbit/s filler). It is
  not a Windows RSS measurement of the recorder.
- `CSL_CRASH_DIR` (a test override) would make the in-process folder differ from the WER
  `DumpFolder`. This only affects dev setups.
- The Home button appears whenever the supervisor reports `restarting`. A restart that wrote no
  crash file (for example a plain exit code 1) opens an empty folder.

### Dependencies on other agents
- **Agent 10 (BENCHMARKS.md, do not edit here):**
  - Line 324: change the H6 row from "Open" to "Addressed in the desktop UI (T2.67): the settings
    estimate applies the measured 1.06-1.09× and shows 1440p144/4K60 guidance. The CQP bitrate is
    an estimate. Windows verification is still open."
  - Line 164 (hotspot table): the "Surface the sizing arithmetic in settings" part is done. The
    "verify on Windows" part remains.
  - "Not measured" section: add "real encoder bitrate per profile (CQP 20 at 1080p60 / 1440p144 /
    4K60) and recorder RSS against `replay.max_memory_mb`". These numbers would replace the
    `CQP_BITS_PER_PIXEL` estimate in `apps/desktop/src/lib/replayEstimate.ts`.
- **Agent 02 / lead (docs/release/crash-reporting.md, lines 65-67):** the "Not built yet → Desktop
  UI" bullet is now done. Settings → About has "Open crash folder" and a "Crash reports" folder
  row, Home links to it while the recorder restarts, and `FolderKind::Crashes` resolves through
  `crash_dir()`.
- **Agent 02 (Windows benchmark plan):** measure the CQP bitrate for the three profiles, and
  confirm that the replay ring's RSS stays within the cap on Windows.

### Recommended next steps
- Once Windows numbers exist, replace `CQP_BITS_PER_PIXEL` and the guide's "estimate" labels
  with measured figures. Cite the BENCHMARKS line in the module doc.
- Optionally use the machine's total RAM (it would need a status field) to warn when the
  suggested limit is a large share of system memory.

## 2026-12-07 — T2.82: T2.81 ring overhead in the replay estimate; T77-11 RAM check

### Tasks completed
- **T2.81 constant (review T77-05).** `RING_OVERHEAD` in `src/lib/replayEstimate.ts` is now
  `{ low: 1.02, high: 1.12 }` (lead decision). 1.02–1.06× is the measured Linux resident ratio
  with the production `PacketArena`. 1.12× is the measured allocated worst case (1.117×, unused
  chunk tails). Windows may count those tails toward the commit charge; that is not measured. The
  header's MEASURED bullet, the constant's doc and the `residentBytes` doc say exactly this and
  cite BENCHMARKS.md §T2.81 "Linux, glibc, synthetic packet sizes". The arithmetic in
  `estimateReplayMemory` is unchanged.
  - Settings copy: "(estimate: bitrate × length, plus 2–12 % buffer overhead from a synthetic
    benchmark)".
  - Effect at the defaults: none of the derived UI strings changed. The 2:30 guide still
    suggests 1.0 / 3.5 / 3.3 GB. 1440p144 now "needs about" 3.4 GB instead of 3.3 GB. The default
    VBR profile still fits the 1 GiB cap: 920 MiB at peak × 1.12.
- **T77-11 (the "Use N GB" button did not check installed RAM).**
  - Rust: new `src-tauri/src/sysmem.rs` with `total_physical_memory()`.
    - Windows: `GlobalMemoryStatusEx().ullTotalPhys`, through a `kernel32` declaration in the
      same style as `launcher.rs::pipe_peer`, with a `// SAFETY:` comment. No new crate:
      `sysinfo` is not a dependency.
    - Linux dev builds: `MemTotal` from `/proc/meminfo`. The parser is pure and unit-tested.
    - Other OSes: `None`.
  - Wire: `AppInfo.total_memory_bytes: Option<u64>` (`#[serde(default)]`), set in
    `get_app_info`. This is the path Settings → About already uses. `AppInfo` is desktop-local,
    not in the golden set, so `NOT_MIRRORED` is unchanged. The sample (16 GiB), `contracts.ts`,
    `contractSchemas.ts` and `app_info.json` were updated together; the JSON was regenerated with
    `pnpm fixtures`.
  - `checkAgainstRam(s, capture, totalBytes)` in `replayEstimate.ts`. `RAM_WARN_FRACTION = 0.25`
    is a judgement, not a measurement; it is commented as such. It returns `null` when RAM is
    unknown. Otherwise it returns:
    - `overBudget`: suggested cap > 25 % of RAM.
    - `exceedsRam`: suggested cap ≥ all of RAM.
    - `shorter`: the longest buffer length below the current one, on the 10 s slider step, whose
      suggested cap fits the 25 % budget, with that cap. `null` if not even 10 s fits.
  - Settings → Replay. This only applies when the limit is below the estimate, which is the only
    time a suggestion is shown:
    - The warning adds "That is more than a quarter of this PC's 16 GB of memory, which the game
      needs too. A 3:00 buffer fits in 4.0 GB." When the suggestion is at least all of the RAM,
      it says "That is more than this PC's 8 GB of memory." When nothing fits, it says "Even the
      shortest buffer needs more: lower the bitrate or resolution."
    - Buttons:
      - "Use a 3:00 buffer" changes only the buffer length.
      - "Use 12.8 GB" is still offered unless it is at least all of the RAM.
      - Both are in a right-aligned, wrapping `.memory-limit__actions` row.
      - Nothing is applied without a click. After shortening, the smaller "Use 4.0 GB" suggestion
        is one more click.
    - `useAppInfo()` (one `get_app_info` per mount, no polling) is shared with the About section.
  - Dev fixtures: `?ram_gb=<n>|unknown` overrides `total_memory_bytes`. This is DEV ONLY; the
    prod-bundle check passes.

### Files
- Created: `apps/desktop/src-tauri/src/sysmem.rs` (3 tests)
- Modified:
  - `apps/desktop/src/lib/replayEstimate.ts`
  - `apps/desktop/src/lib/replayEstimate.test.ts` (+7 tests)
  - `apps/desktop/src/screens/Settings.tsx`
  - `apps/desktop/src/screens/Settings.test.tsx` (+3 tests)
  - `apps/desktop/src/styles/screens.css`
  - `apps/desktop/src/dev/fixtureTransport.ts`
  - `apps/desktop/src/lib/contracts.ts`
  - `apps/desktop/src/test/contractSchemas.ts`
  - `apps/desktop/src/lib/__fixtures__/app_info.json` (regenerated)
  - `apps/desktop/src-tauri/src/contracts_ext.rs`
  - `apps/desktop/src-tauri/src/commands.rs`
  - `apps/desktop/src-tauri/src/lib.rs`
  - `apps/desktop/src-tauri/fixtures/samples.rs`

### Tests
```
pnpm install --frozen-lockfile                      Done
pnpm typecheck                                      tsc -b --noEmit (clean)
pnpm lint                                           exit 0; All matched files use Prettier code style!
pnpm test                                           Test Files 23 passed (23)  Tests 415 passed (415) (was 405)
pnpm build                                          OK: no dev fixture data in the production bundle.
pnpm a11y                                           OK: no serious or critical axe violations (settings-replay 28 rules passed)
src-tauri: cargo fmt --check                        clean
cargo clippy --all-targets -- -D warnings           Finished `dev` profile (no warnings)
cargo test                                          lib: ok. 100 passed; 0 failed (was 97)
                                                    fixtures_up_to_date: ok. 2 passed
scripts/check-windows.sh --all-targets              Finished `dev` profile (x86_64-pc-windows-msvc)
cargo clippy --target x86_64-pc-windows-msvc --all-targets -- -D warnings (win-check-cc env)
                                                    Finished, no warnings
```
The first commit (constant and copy only) was also checked on its own:
`replayEstimate.test.ts` + `Settings.test.tsx` gave 27 passed, and Prettier was clean.

### Outstanding issues
- `GlobalMemoryStatusEx` was type-checked and clippy-checked for Windows, but not run (no
  Windows host). `ullTotalPhys` is the physical memory Windows can use. That is a little less
  than the installed size, which is the safe direction for this check.
- The check only covers suggestions. A limit the player drags up by hand, for example to 16 GB on
  an 8 GB PC, gets no RAM warning. The limit is a ceiling, and the buffer only grows to it when
  the bitrate × length needs it. The sizing-guide rows are not flagged either.
- 25 % is a judgement. Windows recorder memory against the cap is still P-WIN.
- The a11y run covers the default replay page, not the warning state: the state needs settings
  the URL scenarios cannot set.

### Dependencies on other agents
- None required. Lead: BENCHMARKS.md H6 can mark "update the factor to the T2.81 figure" as done
  (T2.82). The review tracker can close T77-05 (desktop part) and T77-11.

### Recommended next steps
- When P-WIN measures recorder commit charge against `replay.max_memory_mb`, replace 1.12 with the
  Windows figure, and the CQP bits-per-pixel with measured encoder bitrates.
- Optional: warn on a hand-set limit above 25 % of RAM as well, and mark guide rows whose
  suggested limit is over budget.

Commits (worktree branch, not pushed):
- `5397c7e` desktop: replay estimate uses the T2.81 arena overhead, 1.02-1.12x (T2.82)
- `a417bab` desktop: check replay memory suggestions against installed RAM (T77-11)

## 2026-12-07 - T2.91: Voice apps help text matches F-03d (several voice apps at once)

### Tasks completed
- The Settings > Audio > "Voice apps" field description was "Executables recorded as voice chat,
  comma separated." It now reads:
  > Executable names of your voice chat apps, comma separated, e.g. Discord.exe,
  > ts3client_win64.exe (TeamSpeak 3) or mumble.exe. Up to 4 running apps are recorded at once,
  > mixed into the Voice track. An app that launched the game, such as Steam, is never recorded
  > as voice, so game audio stays out of the Voice track.
- The claims come from AGENT-03 T2.90. `VOICE_SOURCE_CAP = 4`. Inputs of a role are summed
  into one Voice track. A root whose process tree contains the game is skipped with a warning.
  The three names are the real executables: TeamSpeak 3 64-bit `ts3client_win64.exe` and Mumble
  `mumble.exe`. Matching is case-insensitive (`eq_ignore_ascii_case` in csl-audio `procs.rs`).
  TeamSpeak 5 `TeamSpeak.exe` and Discord PTB/Canary are left out to keep the line short.
- Claims I did not make: which app wins when more than 4 are running (a running capture is never
  pre-empted, so it is not simply list order), and per-app tracks (there is one Voice track).
- The cap is a named constant `VOICE_APPS_AT_ONCE = 4` in `Settings.tsx`, with a comment
  pointing at `VOICE_SOURCE_CAP`. The UI showed no other cap or count, so nothing else needed
  aligning.
- Validation is unchanged: the client mirror `isExeName` and `settings_store.rs::is_exe_name`.
  The contracts' 16-name maximum is still enforced only by the core. Its field error is merged
  into the form on save, as before.

### Files modified
- `apps/desktop/src/screens/Settings.tsx`: `VOICE_APPS_AT_ONCE`, `VOICE_APPS_HELP`, and the
  Voice apps row uses them.
- `apps/desktop/src/screens/Settings.test.tsx`: the new test "F-03d: the voice apps field
  explains names, the 4-app cap and the launcher exclusion". It checks the accessible
  description (names, cap of 4, launcher exclusion). It checks that three comma-separated apps
  are valid. It checks that a non-exe entry shows the existing error, with `aria-invalid` set
  and the error included in the description.

### Tests performed + results
```
pnpm typecheck                     OK
pnpm lint                          eslint 0 warnings; All matched files use Prettier code style!
pnpm test                          Test Files 23 passed (23); Tests 416 passed (416)
pnpm build                         built in 734ms (prod bundle check OK)
pnpm a11y                          15 pages, OK: no serious or critical axe violations
                                   (settings-audio 28 rules passed)
```
`node_modules` and `dist` were removed afterwards.

### Outstanding issues
- None for this task. The executable names were not checked on a Windows host. They come from
  the vendors' install layouts and the AGENT-03 T2.90 list.

### Dependencies on other agents
- None. Optional, Agent 01: export `VOICE_SOURCE_CAP` (or a `MAX_CAPTURED_VOICE_APPS`)
  through `csl-contracts`/fixtures. The UI could then read the cap instead of mirroring 4.

### Recommended next steps
- If the recorder later reports over-cap or game-tree-excluded voice apps in `RecorderStatus`,
  show them next to the field (for example "steam.exe skipped: it runs the game").

Commits (worktree branch, not pushed):
- `5415673` desktop: accurate voice apps help (exe names, 4 at once, launcher excluded) (T2.91)
