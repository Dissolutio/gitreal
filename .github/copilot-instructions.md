# Gitreal contributor instructions

## Architecture and safety

- Tauri 2 Rust backend; Svelte 5 + TypeScript + Vite frontend; use pnpm.
- All git reads go through `gix`. Never add git2/libgit2.
- Git on disk is the source of truth. Never update the UI optimistically.
- Git operations use the CLI through a per-repository serialized job queue.
  After any mutation, re-read state and notify the UI through events.
- Force pushes must always use `--force-with-lease`, never plain `--force`.
- Read [docs/ARCHITECTURE.md](../docs/ARCHITECTURE.md) for module boundaries,
  the native API and current implementation details.

## Performance

- Prioritize low idle RAM and CPU: no polling loops or continuous animation.
- Keep inactive tabs idle; repository metadata watchers are event-driven.
- Virtualize all long lists. Page history and avoid unbounded frontend caches.
- Keep expensive git operations off the main thread.

## Changes and checks

- Keep PRs small and scoped to the issue. Add tests for all Rust logic, including
  edge cases for repository reads and graph layout.
- Before finishing, run `cargo fmt --check`,
  `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked`
  from `src-tauri`; run `pnpm check`, `pnpm test`, and `pnpm build` from the root.
- Keep both dependency lockfiles committed. Do not commit build artifacts.
