# AGENTS.md

## `.agents/` Structure

Project planning, architecture, and progress live under `.agents/`:

- `.agents/research/` — Background research, reference comparisons, and the initial architecture RFC (`04-architecture-rfc.md`).
- `.agents/design/` — Authoritative system design:
  - `architecture.md` — Workspace layout, crate boundaries, and process topology.
  - `protocol-and-core.md` — `harness-protocol` schemas, `HarnessClient`, and `harness-core` traits.
  - `tui-design.md` — `iocraft` TUI architecture and UX design.
- `.agents/implementation/` — Phased delivery tracking:
  - `README.md` — High-level milestone status summary.
  - `MILESTONES.md` — Task-by-task checklist (`[ ]` todo, `[/]` in progress, `[x]` done).

## How to Update `.agents/`

1. **Before coding**: Check `.agents/design/` for relevant invariants and `.agents/implementation/MILESTONES.md` for current milestone scope.
2. **Track progress**: Update task checkboxes in `.agents/implementation/MILESTONES.md` as work starts (`[/]`) and completes (`[x]`), and keep `.agents/implementation/README.md` in sync when a milestone changes state.
3. **Keep design authoritative**: When changing crate boundaries, protocol types, core traits, or architecture decisions, update the corresponding doc in `.agents/design/` in the same change.
4. **Preserve research history**: Treat existing `.agents/research/` files as historical context; add a new numbered file for new investigations instead of rewriting old notes.
5. **Verify changes**: Run `cargo test --workspace` before marking implementation tasks done.
6. **Edit `.agents/` on `main`**: Make all changes to files under `.agents/` directly in the `main` checkout rather than through a git worktree.
