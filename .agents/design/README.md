# `jj-harness` — System Design

This directory holds the authoritative architectural and subsystem design for `jj-harness`.

## Design Documents

- [**architecture.md**](architecture.md) — Locked architectural decisions, Cargo workspace boundaries, crate dependency graph, and process topology evolution (in-process → daemon/HTTP+SSE/ACP).
- [**protocol-and-core.md**](protocol-and-core.md) — `harness-protocol` wire/event schemas, the `HarnessClient` transport trait, and `harness-core` modular trait specifications (`LlmProvider`, `Tool`, `PolicyEngine`, `ApprovalBroker`, `SessionStore`, `LifecycleHook`, `Compactor`).
- [**tui-design.md**](tui-design.md) — `iocraft` declarative TUI component tree, state reduction model, approval UX, slash commands, and keyboard/streaming ergonomics.

## Related Directories

- Research & comparative analysis: [`.agents/research/README.md`](../research/README.md)
- Implementation milestones & task tracker: [`.agents/implementation/README.md`](../implementation/README.md)
