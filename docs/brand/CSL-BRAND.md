# CSL Capture — brand brief (v2, CSL / 8v8.gg alignment)

Status: **adopted 2026-12-06**. This brief replaces the interim "CSL Volt" lime theme in both
apps (`apps/desktop`, `apps/admin`).

Sources:
* CSL artwork supplied by the league (`assets/brand/csl/`, see its README for ownership).
* The public 8v8.gg site (homepage, /highlights, /rust-tournaments, /rust-rankings,
  /rust-anti-cheat), analysed for palette, typography and terminology.

CSL Capture should look like a member of the 8v8.gg family. It is not a copy of the site: use
the same palette, type roles and vocabulary, with our own layouts and components.

## 1. Palette (dark only)

| Token | Hex | Role |
|---|---|---|
| `--csl-bg-0` | `#07080b` | App background, deepest |
| `--csl-bg-1` | `#0a0d13` | Main canvas |
| `--csl-surface-1` | `#0f1218` | Cards and panels |
| `--csl-surface-2` | `#12151c` | Raised cards, popovers |
| `--csl-border` | `#232a34` | Hairlines and dividers |
| `--csl-red` | `#e01e2b` | **Primary accent**: primary buttons, live/REC, focus ring at 45 % |
| `--csl-red-hot` | `#ff2b3a` | Hover/pressed and glow |
| `--csl-red-deep` | `#c01820` / `#8e1218` | Gradients, destructive backgrounds |
| `--csl-blue` | `#2058e0` | Secondary accent. "Blue team" in versus layouts |
| `--csl-gold` | `#f5c832` / `#fcd34d` | Crown motif, top-placement, VIP. Never body text |
| `--csl-success` | `#37d05a` | Uploaded, verified, online |
| `--csl-warn` | `#e8b23c` | Warnings |
| `--csl-text` | `#f3f4f6` | Primary text |
| `--csl-text-2` | `#9ca3af` | Secondary text |
| `--csl-text-3` | `#8b93a1` | Tertiary text (≥ 5.0:1 on every surface). `#6b7280` fails AA everywhere (4.02–4.14) — disabled text only |

Red vs blue is the league's core visual idea, used in every banner and in versus layouts. Use red
for "you / primary action" and blue for the opposing side. Never use red and green together as the
only way to tell states apart; always add an icon or label.

### Accessible text variants (measured, see apps/admin `tokens.test.ts`)
Raw red/blue fail AA as text on our surfaces (3.92 / 3.15). Use `--accent-text` `#ff5964` and
`--secondary-text` `#6f9bff` for text; text on red buttons is white `#ffffff` (4.78), hover darkens to
`#c01820`. Focus = solid `--csl-red-hot` outline (≥ 4.2:1) + 45 % red halo.
Shared token file: `apps/admin/src/styles/csl-tokens.css` (copy verbatim to the desktop).

## 2. Typography

All fonts are bundled locally from `@fontsource/*` (OFL/Apache). There are no runtime CDN
requests (privacy, offline use).

| Role | Family | Use |
|---|---|---|
| Body/UI | **Inter** | Everything by default; tabular numerals for stats |
| Display | **Roboto Condensed** 700/800, uppercase, letter-spacing 0.02em | Page titles, format names, big stats |
| Accent | **Kaushan Script** | Sparingly: one word per screen at most (e.g. "Clutch!" on a highlight card) |
| Mono | system `ui-monospace` | IDs, logs, diagnostics |

The 8v8.gg site also uses Press Start 2P. **Do not use it** in CSL Capture: it hurts legibility
at UI sizes.

## 3. Motifs

* **Crown.** A small crown sits above the "CSL" wordmark and the format names in every banner.
  Use a simple outlined crown glyph (our own SVG) for "best", "top clip" and "MVP".
* **Ember and smoke.** Use soft red radial glows behind hero art. Do not use full-screen particle
  effects: they cost GPU while the game runs (see BENCHMARKS.md, UI idle budget).
* **Hard-edged cards.** Use 6–8 px radius, a 1 px `--csl-border` and, on hover, a red ring at
  35 %.

## 4. Formats, banners and maps

| Format | Name | Banner |
|---|---|---|
| 1v1 | Solos | `banner-1v1-solos.webp` |
| 2v2 | Duos | `banner-2v2-duos.webp` |
| 5v5 | Quintet | `banner-5v5-quintet-deadmans.webp` |
| 8v8 | 8v8 | `banner-8v8-boulderfields.webp` |

* **Map art.** Gobi, Boulderfields and Deadmans. When a match's map is unknown, show the format
  banner. Never guess the map.
* **Contract gap.** The match/round contracts do not carry a map field yet. The proposed additive
  `map: Option<String>` (ADR-0011 compatible) is tracked as F-19. Until it lands, map art appears
  only where the source data really names the map.

## 5. Ranks

The ladder is "Seven tiers. One ladder.": **Wood, Bronze, Silver, Gold, Diamond, Godly, Demonic**.

* A tier is a *seat on the combined ladder* (100 seats per tier; Wood is everyone outside the top
  hundred), not a score.
* The rank badges are **CSL rank tiers only**. Never reuse them for highlight scores, clip quality
  or achievements.
* A player's tier is shown only when the CSL directory adapter provides it (`csl-telemetry`
  `CslDirectory`). We do not invent a rankings API. If it is missing, show nothing.
* Diamond and Godly have no badge yet. Show a text chip until CSL supplies the art.

## 6. Terminology (match 8v8.gg)

| Use | Not |
|---|---|
| League, scrim, match, round | game, lobby |
| Clan, roster | team (team is fine only in "red team / blue team") |
| Tier, ladder, seat | rank points, LP |
| Highlights, clip | moments (Medal's term), plays |
| "Login with Steam" | "Sign in" |
| Hubs: **NA** and **EU** | regions |
| "Team wipe" (highlight kind) | kept: the wiped side is the red/blue team in that match |

## 7. Copy tone

Short, confident and a little cocky, the same voice as the banners ("A place where you can't get
carried", "Bring a teammate, blame them later"). Use this tone for empty states and celebrations.
Settings, errors, privacy and anti-cheat text stay plain and precise.

## 8. Accessibility and performance budgets (unchanged)

* WCAG AA contrast. Admin keeps axe at 0 violations.
* `prefers-reduced-motion` is respected.
* Hero images are lazy-loaded WebP, at most 400 KB each.
* No animation runs while the window is hidden or minimised (the recorder runs next to the game).

## 9. Relationship to Medal.tv (ADR-0015)

8v8.gg's League Highlights name Medal.tv as the League's clip partner. **Decision (owner,
2026-12-06): CSL Capture stays separate from Medal.** No Medal integration or branding, and no
claim that CSL Capture feeds League Highlights, the Clipper badge or XP.

**Partner status.** CSL Capture is a CSL partner product (owner, 2026-12-06). Approved descriptor
for the apps: "Official CSL partner" (About screen, login screen footer, first-run footer, installer
pages and the Windows "Apps & features" entry — owner confirmed 2026-12-07). Use CSL's
exact preferred wording if the league supplies one.
