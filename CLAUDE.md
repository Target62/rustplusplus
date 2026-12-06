# CLAUDE.md — persistent instructions for every agent working on CSL Capture

Read first: ARCHITECTURE.md, then the section of AGENTS.md for your role, then TASKS.md.
Resume protocol after any interruption: `git log --oneline -20`, read PROGRESS.md and
TASKS.md, run the verification commands below, continue from the last verified milestone.

## Hard rules
* Never read/write game process memory, inject into the game, hook its APIs, or draw into it.
  Never bypass or interfere with Easy Anti-Cheat. Never claim official EAC approval.
* Never ship fake data in production paths. Dev-only mocks must be compiled/gated out of
  release builds and labelled as such.
* Never put permanent R2/S3 credentials (or any secret) in the desktop app or the repo.
* Do not invent CSL/8v8.gg APIs. Use the adapter traits in `csl-telemetry` and document
  needed infrastructure.
* Shared types live in `crates/csl-contracts`. Do not duplicate them. Breaking changes need an
  ADR in DECISIONS.md and lead approval.
* Stay inside your owned paths (AGENTS.md). To change another agent's area, write the request
  in your report under "Dependencies on other agents".
* Performance claims require measurements recorded in BENCHMARKS.md with the method.

## Conventions
* Rust 2024 edition, stable toolchain. `cargo fmt`, `cargo clippy -- -D warnings` clean.
* Errors: `thiserror` in libraries, `anyhow` only in binaries. No `unwrap()` outside tests
  except with an `// INVARIANT:` comment.
* `unsafe` only in Windows FFI modules, each block with a `// SAFETY:` comment.
* Windows-only code behind `#[cfg(windows)]`, must pass
  `cargo check --target x86_64-pc-windows-msvc -p <crate>`.
* Add dependencies to your own crate's `Cargo.toml` (not the root) to avoid merge conflicts.
* TypeScript: strict mode, no `any`, ESLint + Prettier, pnpm.
* Commit messages: `<area>: <imperative summary>`; small, focused commits.

## Verification commands (Linux dev container)
```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio
(cd apps/desktop && pnpm install && pnpm typecheck && pnpm test && pnpm build)
(cd apps/admin && pnpm install && pnpm typecheck && pnpm test && pnpm build)
```
PostgreSQL 16 for tests: `pg_ctlcluster 16 main start`; test DB URL in TESTING.md.

## Agent report (mandatory at the end of every task)
Write `docs/agents/AGENT-NN-<slug>.md` (append a dated section) containing: tasks completed,
files created/modified, tests performed + results (paste summary lines), outstanding issues,
dependencies on other agents, recommended next steps. The lead consolidates these into
PROGRESS.md / TASKS.md / TESTING.md / CHANGELOG.md — agents do not edit those shared files.
