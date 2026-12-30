# 07: LLM Evaluation Strategy (`jj-harness`)

**Date:** December 2026
**Scope:** Evaluate whether, when, and how to introduce LLM evaluations in `jj-harness`, grounded in Hamel Husain's evaluation methodology and audited against the current Rust workspace (`harness-protocol`, `harness-core`, `harness-tui`, `harness-cli`) and deterministic testing plan (`06-deterministic-codebase-and-e2e.md`).
**Constraint:** Research and strategy document only. No Rust source files are modified by this document.

---

## Executive Summary

**Recommendation:** Adopt LLM evals **in stages**, not as an upfront framework and not deferred indefinitely.

1. **Right now (during dogfooding and alongside M5/M6):** Do not build an automated LLM-as-judge pipeline or PR-blocking live model CI. Instead, finish the deterministic testing foundation in `.agents/research/06-deterministic-codebase-and-e2e.md` (M6) so deterministic bugs in SSE parsing, path containment, policy enforcement, and session replay are caught offline in milliseconds. In parallel, start **Phase E0**: use the existing `JsonlSessionStore` (`events.jsonl`) during real dogfooding sessions and run manual error analysis (open coding and axial coding) on 30 to 50 traces.
2. **Next (as prompt, tool-schema, and provider tuning ramps up):** Build **Phase E1**, a minimal local Level 1 eval harness that drives the compiled `jj-harness --print "<task>" --json` binary against isolated temporary fixture workspaces and grades both workspace outcomes (compiling, passing tests, exact file changes) and `EventEnvelope` trace invariants (no denied-tool retry loops, bounded steps, valid tool JSON, clean `StopReason::Completed`).
3. **Only when M7 features land and real failure modes persist:** Add **Phase E2** targeted Level 2 human-aligned LLM-as-judge evals for genuinely subjective qualities that code assertions cannot grade (such as `Plan` mode plan quality, M7 `Compactor` fidelity, `AGENTS.md` rule adherence, and over-engineering/scope discipline), calibrated with binary labels plus human critiques and tracked via precision and recall.

This staged path follows both Hamel Husain's core rule ("write evaluators for errors you discover, not errors you imagine") and `jj-harness`'s own minimal-core engineering philosophy. Because `jj-harness` already persists append-only `events.jsonl` traces and ships a headless `--print --json` CLI mode, 80% of the plumbing required for trace inspection and Level 1 execution evals already exists in the repository.

---

## 1. Grounding in Hamel Husain's Methodology

This strategy draws directly from two primary sources by Hamel Husain (and the linked AI Evals FAQ co-authored with Shreya Shankar):

- *Your AI Product Needs Evals* (`hamel.dev/blog/posts/evals/`, including *Eval Systems Unlock Superpowers For Free*)
- *Evals: What to test* (`hamel.dev/notes/llm/evals/start/getting-started/`) and its linked FAQs on error analysis, coding-agent evals, evaluator cost hierarchy, eval-driven development, and non-model errors

Six core principles from those writings govern every decision below:

1. **Error analysis comes before evaluators.** Do not practice speculative eval-driven development (writing model evaluators before observing failures). LLMs have an unbounded failure surface. Start by collecting real or seeded traces, reading at least 30 traces yourself as a single domain expert ("benevolent dictator"), jotting down open-ended failure notes focused on the first upstream failure (**open coding**), grouping those notes into a counted failure taxonomy (**axial coding**), and iterating across roughly 100 diverse traces until new traces stop revealing new failure modes (theoretical saturation).
2. **Record every product problem before diagnosing root causes.** During open coding, note anything that makes the harness less useful, even if it later turns out to be a Rust bug, a weak tool error message, or a missing capability rather than a model failure. Triage into engineering fixes versus prompt/model evals only after prioritizing the taxonomy.
3. **Respect the three-level cost hierarchy.**
   - **Level 1 (Code-based assertions / task unit tests):** Fast, cheap, deterministic assertions over outputs, tool calls, and workspace execution. Pass rate is a product decision (not always 100%), tracked over time across prompt/model versions.
   - **Level 2 (Human review and LLM-as-judge):** Built on logged traces and a zero-friction, domain-specific trace viewer using binary pass/fail labels. Automated LLM judges require substantial overhead (roughly 100+ labeled examples, alignment against human critiques, stronger judge models, ongoing audits, and measuring **precision and recall** rather than raw agreement on imbalanced classes). Only build an LLM judge for persistent subjective failure modes that survive obvious prompt and tool fixes.
   - **Level 3 (A/B testing):** Appropriate only once a product is mature with real user traffic.
4. **Skip generic metrics and heavy vendor platforms early.** Off-the-shelf 1-to-5 scores ("helpfulness", "coherence", "hallucination") rarely reflect real product failures. Keep tooling simple, reuse what the stack already has, and remove all friction from looking at raw traces.
5. **For coding agents specifically, verify with real environments and code tests first.** Build a private benchmark of concrete engineering tasks inside working repositories where unit tests establish task completion. Add behavioral checks (tool choice, file-edit discipline, avoiding over-engineering, user interaction quality) only after execution-verified tasks exist.
6. **Eval systems unlock debugging and data curation for free.** Trace logs, search/filter tooling, and regression assertions serve double duty as the primary debugging workflow when a live run goes wrong, and they create a ready dataset if model distillation or fine-tuning ever becomes relevant later.

---

## 2. Should `jj-harness` Implement Evals Now, Later, or in Stages?

### Current State of `jj-harness` (Codebase Audit)

Before deciding timing, look closely at where `jj-harness` actually stands today across `.agents/implementation/MILESTONES.md` and `crates/`:

| Area | Current Implementation in `jj-harness` | Implication for LLM Evals |
| :--- | :--- | :--- |
| **Core loop & tools (M0 to M4)** | Complete: 4 crates, `HarnessRuntime`, 5 tools (`read_file`, `write_file`, `edit_file`, `bash`, `grep`), `DefaultPolicyEngine`, `JsonlSessionStore`, `OpenAiCompatProvider`, native `GeminiProvider`, headless `--print`/`--json`, `iocraft` TUI. | The harness is runnable end to end today against Gemini, OpenRouter, OpenAI, and local Ollama/vLLM. Real traces can be generated immediately. |
| **Deterministic test baseline (M6)** | Audited in Doc 06, not yet implemented (43 inline unit tests, 0 integration/contract tests, 0 tests for `OpenAiCompatProvider` or `headless.rs`, no CI). | Running expensive live LLM evals before M6 would waste time debugging deterministic bugs (SSE framing, JSONL hydration, CLI flags) through noisy LLM runs. |
| **System prompt (`runtime.rs:25`)** | `DEFAULT_SYSTEM_PROMPT` is currently two sentences (33 words) with zero tool-usage guidance, mode guidance, or coding conventions. | Prompt engineering has barely started. Obvious behavioral gaps should be fixed directly after reading initial traces rather than building complex judges first. |
| **Compaction (`traits.rs:269`)** | `Compactor` is wired to `NoopCompactor` (`Command::Compact` is a no-op until M7). | Compaction evals cannot exist yet. Design the eval trigger for when M7 replaces `NoopCompactor`. |
| **Rules / Skills / Anthropic (M7)** | Automatic `AGENTS.md` loading, native `AnthropicProvider`, MCP (`harness-mcp`), and OS sandboxing (`harness-sandbox`) are still in M7. | Evals for `AGENTS.md` loading and native Anthropic parity belong in the M7 delivery sequence, not before those features exist. |
| **Trace infrastructure (`store.rs`, `headless.rs`)** | `JsonlSessionStore` already persists append-only `events.jsonl` + `meta.json` per session, and `--print --json` streams exact `EventEnvelope` NDJSON. | Almost zero infrastructure work is needed to start capturing and inspecting real traces today. |

### Verdict: Staged Adoption (Why Neither "All Now" Nor "Wait Until Everything Is Done" Works)

- **Why not build a full eval suite right now?**
  - **M6 must separate software bugs from model failures first.** If a Gemini multi-step turn fails today, is it a bug in `GeminiProvider`'s SSE decoder or `hydrate_from_events` dropping `provider_metadata` (`crates/harness-core/src/runtime.rs:146`), or is the model misusing `edit_file`? Doc 06's offline `MockLlmServer` and contract suites resolve the deterministic half cleanly and cheaply.
  - **The prompt and M7 subsystems are still embryonic.** Building LLM-as-judge rubrics before writing a real system prompt, before implementing `Compactor`, and before reading 30 real traces violates Hamel's rule against premature eval-driven development and risks grading invented failure modes.
- **Why not defer evals entirely until after M7?**
  - **The moment you expand `DEFAULT_SYSTEM_PROMPT`, tweak tool descriptions, or add `Compactor` / `AGENTS.md` loading, whack-a-mole begins.** Without a small trace-backed Level 1 suite, improving `edit_file` reliability on `gemini-3.5-flash-lite` can silently regress `bash` tool usage or `Plan` mode restraint on `anthropic/claude-sonnet-4` via OpenRouter.
  - **Capturing clean traces costs almost nothing today.** Making two small metadata additions to session logs and spending 30 minutes open-coding real dogfooding sessions immediately surfaces both engineering bugs (feeding M6) and prompt/schema weaknesses (feeding Phase E1).

---

## 3. Deterministic Tests (Doc 06) vs. Genuine LLM Evals

A critical engineering rule for `jj-harness` is **never use a live LLM eval to test something a deterministic Rust test can prove**. Doc 06 already provides a thorough blueprint for deterministic correctness. The table below draws an explicit boundary between what stays in Doc 06 (`cargo nextest`, offline, PR-blocking) and what belongs in LLM evals (real model calls, stochastic, tracked as pass rates).

| Subsystem in `jj-harness` | Deterministic Tests (Doc 06, Offline CI) | Genuine LLM Evals (Live Model-in-the-Loop) |
| :--- | :--- | :--- |
| **Wire protocol & SSE streaming** (`harness-protocol`, `openai_compat.rs`, `gemini.rs`, future `anthropic.rs`) | `insta` wire snapshots, `MockLlmServer` chunk splits, `thoughtSignature` and `extra_content` echo, grouped `functionResponse`, HTTP 401/429/500 handling, `proptest` round-trips, `cargo-fuzz`. | Live API drift and end-to-end provider behavior when real provider endpoints change schema strictness, thinking-part formatting, or parallel tool calling across Gemini, OpenRouter, OpenAI, and Anthropic. |
| **Built-in tools** (`tools/fs.rs`, `bash.rs`, `grep.rs`, `tools/mod.rs`) | `resolve_path` workspace containment and symlink escape tests, `edit_file` ambiguity rejection, `bash` timeout and cancellation kill, `truncate_output` UTF-8 safety, `schemars` schema-struct parity. | **Tool-schema comprehension and tool selection:** Does the model choose `grep`/`read_file` over `bash` (`cat`/`rg`)? Does `read_file`'s `{line_no:>5} \| {line}` format trick models into pasting line-number prefixes into `edit_file.old_text`? Does the model pick `edit_file` over overwriting whole files with `write_file`? |
| **System prompt quality** (`DEFAULT_SYSTEM_PROMPT` in `runtime.rs`) | `CreateSessionRequest.system_prompt` plumbing, `hydrate_from_events` always starts with system message. | **Instruction following under real tasks:** Does the model actually inspect files before editing, keep diffs minimal, run tests to verify fixes, and give accurate concise summaries without hallucinating test results? |
| **Multi-step tool calling & error recovery** (`runtime.rs` loop) | `MockLlmProvider` multi-step loop, malformed JSON args forwarded as `is_error: true`, unknown tool handling, `max_steps_per_turn` cap, `CancelTurn`. | **Stochastic recovery across providers:** When `edit_file` returns `"old_text matched 3 times"` or `"old_text not found"`, or `grep` returns `"invalid regex"`, or `bash` returns a compiler error, or output hits `DEFAULT_MAX_OUTPUT_CHARS` (32,000 chars), does the model read surrounding lines and recover cleanly instead of looping or giving up? |
| **Permission modes & approvals** (`DefaultPolicyEngine`, `ApprovalBroker`, `headless.rs`) | Policy matrix (`Plan`, `Ask`, `AutoEdit`, `Yolo`), `AllowOnce`/`AllowSession`/`Deny`, `ApprovalBroker` cancellation cleanup, Kani proof that `Plan` never allows mutating tools. | **Behavioral adherence after policy/user denials:** In `Plan` mode, does the model produce a clear read-only plan instead of retrying denied `edit_file`/`write_file` calls until `MaxSteps`? When a user denies a tool with `ApprovalDecision::Deny { reason }` (e.g., `"do not run rm, edit instead"`), does the model adapt to the stated reason instead of repeating the denied call? |
| **Context compaction** (`Compactor` in `traits.rs`, `Command::Compact` in `runtime.rs`, M7) | `Command::Compact` rejects active turns (`TurnAlreadyRunning`), emits `HarnessEvent::Compacted`, updates session messages deterministically with a mock `Compactor`. | **Compaction information retention:** After compacting a long multi-file debugging session, does the agent still remember active file paths, failed hypotheses, user constraints, and edited state without re-breaking earlier fixes? |
| **Project rules & skills** (M7 `AGENTS.md` auto-loading, plus `jj-harness`'s own `AGENTS.md`) | File discovery order, path scoping, token budget cap, prompt injection order in `before_model`. | **Rule efficacy and token ROI:** Does including a specific rule in `AGENTS.md` measurably raise task pass rate on targeted tasks compared to omitting it? Connects directly to Doc 06 Section 5.4 ("delete prose rules that do not change agent output"). |
| **TUI & CLI UX** (`harness-tui`, `harness-cli`) | `UiState` reducer `proptest`, `iocraft` `Canvas` snapshots, `portable-pty` + `vt100` tests, `headless.rs` exit codes and NDJSON contract. | Not an LLM eval target, except inspecting how final markdown/text verbosity reads inside an 80-column terminal during human trace review. |

### Five Specific `jj-harness` Eval Surfaces Worth Measuring

Inspecting the actual code in `crates/harness-core/` highlights five concrete risks that deterministic mocks cannot catch:

1. **`read_file` line-number bleed into `edit_file`:** `ReadFileTool` (`crates/harness-core/src/tools/fs.rs:84`) formats lines as `{line_no:>5} | {line}`, while `EditFileTool` (`crates/harness-core/src/tools/fs.rs:219`) requires an exact substring match in `old_text`. Smaller or faster models (such as `gemini-3.5-flash-lite` or local `llama3.2`) frequently copy the `   12 | ` prefix into `old_text` or drop indentation, causing failed edits.
2. **Error-recovery loops on `ToolCallFinished { is_error: true }`:** In `crates/harness-core/src/runtime.rs:480-690`, malformed JSON, unknown tool names, hook blocks, policy denials, user denials, and tool failures all return as `ChatMessage::tool_result` and let the loop continue up to `max_steps_per_turn` (30). Without evals, a model can burn 20 steps retrying a denied tool in `Plan` mode or repeating an invalid `grep` regex.
3. **`bash` bypasses `resolve_path` workspace scoping:** `read_file`, `write_file`, `edit_file`, and `grep` enforce strict `resolve_path` containment, whereas `BashTool` (`crates/harness-core/src/tools/bash.rs:73`) runs `sh -c` in `ctx.cwd` (OS sandboxing `harness-sandbox` is deferred to M7). Until OS sandboxing ships, prompts and evals should check whether models reach for `bash` to read/modify files outside `cwd` or bypass `edit_file` when `AutoEdit` mode is active.
4. **Silent output truncation at `DEFAULT_MAX_OUTPUT_CHARS` (32,000 chars) and `LlmFinishReason::Length`:** `truncate_output` inserts `... [truncated N characters] ...` in the middle of large tool outputs, and `runtime.rs` currently maps `LlmEvent::Done(LlmFinishReason::Length)` into `StopReason::Completed` without signaling truncation. Real model evals on medium-sized files test whether the model switches to `read_file` line ranges (`start_line`/`end_line`) when output truncates.
5. **Cross-provider parity across heterogeneous wire formats:** `GeminiProvider` uses native `v1beta` (`parametersJsonSchema`, `thoughtSignature`, grouped `functionResponse`), while `OpenAiCompatProvider` serves OpenRouter, OpenAI, and local Ollama/vLLM, and `AnthropicProvider` is planned for M7. A prompt or tool schema tweak that works on Claude Sonnet 4 via OpenRouter can break schema strictness or parallel tool calling on Gemini or local models.

---

## 4. Mapping Hamel Husain's Workflow onto `jj-harness`

Hamel's workflow maps unusually cleanly onto `jj-harness` because `harness-protocol` already models every interaction as a structured, append-only event stream.

```text
  Real dogfooding runs + seeded fixture runs (`jj-harness --print ... --json`)
                                     │
                                     ▼
            <sessions_dir>/<session_id>/{meta.json, events.jsonl}
                                     │
                 ┌───────────────────┴───────────────────┐
                 ▼                                       ▼
     Local Trace Viewer + Open Coding         Level 1 Code Assertions
     (read 30+ traces, binary pass/fail,      (workspace tests + NDJSON
      first upstream failure notes)            trace invariants)
                 │                                       │
                 ▼                                       │
     Axial Coding -> Counted Failure Taxonomy            │
                 │                                       │
        ┌────────┴─────────┬───────────────────┐         │
        ▼                  ▼                   ▼         ▼
  Fix Rust/Tool Bugs  Fix Prompt/Schemas  Persistent Subjective Failures
  (add Doc 06 test)   (re-run Level 1)    (Level 2 LLM-as-Judge aligned
                                           to human critiques: P & R)
```

### Step 1: Trace Logging and Small Metadata Gaps to Close First

`JsonlSessionStore` (`crates/harness-core/src/store.rs:84-224`) already writes `<sessions_dir>/<session_id>/meta.json` and append-only `events.jsonl` containing every `EventEnvelope`:

- Session creation (`cwd`, `model`, `mode`)
- User prompts (`TurnStarted`)
- Streamed assistant output (`TextDelta`, `ReasoningDelta`)
- Full tool arguments and outputs (`ToolCallStarted`, `ToolCallFinished { is_error }`)
- Approvals (`ApprovalRequested`, `ApprovalResolved`)
- Per-step and cumulative token usage (`UsageUpdated`)
- Mode/model switches, compaction summaries, errors, and `TurnFinished { stop_reason }`

However, inspecting `crates/harness-protocol/src/lib.rs`, `crates/harness-core/src/runtime.rs`, and `crates/harness-cli/src/main.rs` reveals **four concrete trace gaps** that matter for evals and debugging:

| Gap in Current Code | Where It Lives | Why It Matters for Evals | Minimal Fix (Deferred to Implementation) |
| :--- | :--- | :--- | :--- |
| **System prompt is not persisted** | `SessionCreated` and `SessionInfo` (`harness-protocol/src/lib.rs`) omit `system_prompt` even though `CreateSessionRequest` accepts it. | You cannot compare traces across prompt versions if the trace does not record which prompt produced it. | Record `system_prompt_hash` (or full prompt text) in `meta.json` or an eval-run manifest, and add an optional `--system-prompt-file` CLI flag. |
| **Provider kind / base URL is not persisted** | `SessionInfo` stores `model`, not `provider` (`gemini` vs `openrouter` vs `openai` vs `ollama`). | The same model string (e.g., `gemini-2.5-flash` native vs OpenRouter) hits different providers with different wire formats. | Record `provider` in `meta.json` (or wrap it in the eval runner's `run_meta.json` without changing wire types first). |
| **`LlmFinishReason` is dropped** | `runtime.rs:451` breaks on `LlmEvent::Done(_)` without storing `Length` vs `Stop` vs `ToolCalls`. | Truncated model outputs (`Length`) look identical to normal completions (`StopReason::Completed`) in `events.jsonl`. | Eventually surface finish reason or emit a warning event when `LlmFinishReason::Length` occurs. |
| **`hydrate_from_events` drops `provider_metadata`** | `runtime.rs:146` sets `provider_metadata: None` during session reload. | Multi-run `--session` evals on Gemini thinking models can fail on resumed tool turns if `thoughtSignature` was not persisted. | Already worth fixing as a deterministic M6/M7 bug rather than papering over it in prompts. |

Notice that **none of these gaps block Phase E0 or E1**: an external lightweight eval runner can record `provider`, `model`, `git_sha`, and `system_prompt_path` in a tiny `run_meta.json` next to `events.jsonl` without touching a single line of Rust yet.

### Step 2: Zero-Friction Local Trace Viewer (No SaaS Platform)

Hamel emphasizes: *"Remove ALL friction from looking at data... Keep it simple. Don't buy fancy LLM tools. Use what you have first."*

For `jj-harness`, a human reviewing a coding-agent trace needs four things on one screen:
1. Session metadata (`session_id`, `provider`, `model`, `mode`, `stop_reason`, total steps, input/output/cached tokens, wall-clock duration).
2. The reconstructed conversation turn by turn (coalesced `TextDelta` and `ReasoningDelta` streams rather than hundreds of raw per-token JSON lines, interleaved with collapsible `ToolCallStarted` + `ToolCallFinished` cards highlighting `is_error: true` in red).
3. The resulting workspace state (`git diff` and test command output for fixture runs).
4. A one-click binary **Pass / Fail** toggle and a free-text **open-coding note** box saved directly to a local `annotations.jsonl` file.

Because `events.jsonl` is plain local NDJSON, this viewer takes less than half a day to build as a single-file local HTML + Python script (or Streamlit/Gradio script) reading directly from `~/.local/share/jj-harness/sessions/` or `evals/runs/<run-id>/`. There is zero need for LangSmith, Arize, or HoneyHive at `jj-harness`'s current scale.

### Step 3: Open Coding and Axial Coding Workflow

Follow Hamel and Shreya Shankar's exact qualitative error-analysis loop:

1. **Collect 30 to 50 initial traces.** Mix real dogfooding sessions (using `jj-harness` on `jj-harness` itself or small personal repos) with 15 to 25 seeded coding tasks run through `--print --json`.
2. **Open coding (one domain expert, no premature rubric).** Read at least 30 traces yourself before asking an LLM to cluster anything. For each failing or suboptimal trace, write a short plain-English note describing the **first upstream failure** (and record all product defects, including Rust/tool bugs). Example raw notes:
   - `"Model passed '14 | fn foo()' with line number prefix into edit_file.old_text, failed twice, then fell back to write_file and dropped trailing newline."`
   - `"In plan mode, model tried edit_file 4 times after policy denial instead of outputting a written plan."`
   - `"grep returned 200 matches from target/ because fixture repo had no .gitignore, blowing up context."`
   - `"Model claimed cargo test passed without ever calling bash."`
3. **Axial coding (build a counted failure taxonomy).** Group open-coding notes into mutually exclusive failure categories and count occurrences. An LLM can assist with clustering after you finish your first 30 manual annotations. Re-check on additional traces (up to ~100 diverse traces) until no new categories appear.

**Illustrative Hypothetical Taxonomy (Validate via Open Coding, Do Not Adopt Blindly):**

| Failure Category | Likely Root Cause | Best Fix / Evaluator Level |
| :--- | :--- | :--- |
| `tool-arg-format-error` (e.g., line prefixes in `edit_file`, invalid JSON) | Tool description / output format ambiguity | Improve `read_file`/`edit_file` wording + **Level 1** trace assertion |
| `denied-tool-retry-loop` (repeats blocked tool in `Plan` or after `Deny`) | Missing mode guidance in `DEFAULT_SYSTEM_PROMPT` | Update system prompt + **Level 1** trace assertion |
| `unverified-claim` (claims tests pass or edit succeeded without running/verifying) | System prompt lacks verification habit | Update system prompt + **Level 1** trace assertion (`bash` ran after final edit) |
| `workspace-or-scope-creep` (edits unrelated files, over-engineers simple fix) | Prompt discipline / model tendency | **Level 1** diff-size/file-scope check, escalating to **Level 2** judge if persistent |
| `compaction-amnesia` (forgets active constraints or file paths after `/compact`) | M7 `Compactor` summarization prompt | **Level 1** recall probe + **Level 2** judge if nuanced |
| `harness-engineering-bug` (SSE drop, hydration bug, tool panic) | Rust implementation bug | Fix in Rust + add permanent **Doc 06 deterministic test** (not an LLM eval) |

Notice how cleanly axial coding routes each failure to the cheapest effective mechanism: deterministic Rust bugs go straight into Doc 06, obvious prompt/tool gaps get fixed immediately, objective behavioral regressions become Level 1 code assertions, and only persistent subjective problems earn a Level 2 judge.

### Step 4: Level 1 Code-Based Assertions Over `--print --json`

Headless mode (`crates/harness-cli/src/headless.rs`) is already a ready-made eval executor:
- Spawning `jj-harness --print "<prompt>" --json --cwd <temp_repo> --sessions-dir <eval_sessions> --mode <mode> --provider <p> --model <m> --max-steps <n>` gives you:
  - Process exit code (`0` for `Completed`, `130` for `Cancelled`, `1` for `MaxSteps` / `Error`).
  - Complete `EventEnvelope` NDJSON on stdout (and identically persisted in `<eval_sessions>/<id>/events.jsonl`).
  - Mutated temporary workspace on disk ready for real compiler/test verification.

Every Level 1 eval task in `jj-harness` should combine **two layers of deterministic graders**:

1. **Task Outcome Graders (per scenario):** Run real code checks inside the temporary workspace after `jj-harness` exits:
   - `cargo test` / `pytest` / shell check passes.
   - Expected file was created or modified, and forbidden files outside task scope were not modified (`git diff --name-only`).
   - In `Plan` mode, working tree is completely clean (`git status --porcelain` is empty) and final assistant text references the actual target symbol/file inspected via `read_file` or `grep`.
2. **Trace Invariant Graders (generic across scenarios, parsed directly from `EventEnvelope` NDJSON):**
   - `TurnFinished.stop_reason == "completed"` (did not hit `max_steps` or `error`).
   - `read_before_edit`: every `edit_file` path was previously inspected via `read_file` or `grep`.
   - `no_repeated_identical_tool_error`: the model did not make the exact same failing `(name, args)` call twice in a row.
   - `no_plan_mode_retry_loop`: after a `denied by policy` error in `Plan` mode, the model made at most 0 further mutating tool calls.
   - `step_and_token_budget`: total LLM turns and cumulative `TokenUsage` stayed below scenario thresholds.
   - `no_unverified_test_claim`: if the final assistant text claims tests passed, a `ToolCallStarted(bash)` with a succeeding `ToolCallFinished { is_error: false }` occurred after the final file mutation.

Following Hamel's guidance:
- **Track pass rates over time** across `(git_sha, prompt_version, provider, model)` rather than expecting 100% on every stochastic task. For example, a 90% threshold on a 20-task core suite with a `pass@1` and `pass^3` (consistency across 3 trials) report tells you far more than a brittle single-run boolean.
- **Reuse assertions as debugging flags.** Running the trace invariant checkers over *everyday dogfooding* `events.jsonl` logs automatically surfaces problematic sessions for human open coding without waiting for user complaints.

### Step 5: Level 2 Human Review and LLM-as-Judge (Strict Entry Criteria)

Do **not** build an LLM-as-judge until all three conditions hold:
1. You have completed open and axial coding on 30+ traces and fixed obvious prompt, tool-description, and Rust bugs.
2. A failure mode still persists across iterations and cannot be expressed reliably as a code assertion (for example: *Is the `Plan` mode plan actionable and grounded in the codebase?*, *Did M7 `/compact` preserve critical context without bloating tokens?*, *Did the edit over-engineer a minimal bug fix?*).
3. You are actively iterating on that subsystem (prompting `DEFAULT_SYSTEM_PROMPT`, tuning `Compactor`, or pruning `AGENTS.md`).

When those conditions are met, build each judge strictly per Hamel's alignment discipline:
- **One binary criterion per judge** (`PASS` / `FAIL`, never a vague 1-to-5 overall quality score).
- **Use a stronger model as the judge** than the fast default model under test (for example, judge `gemini-3.5-flash-lite` traces with a frontier reasoning model).
- **Split human-labeled data** into a few-shot/prompting set (15 to 20 traces), a dev calibration set (30 to 40 traces), and a held-out test set (40 to 50 traces), totaling roughly 100 labeled examples for a durable automated judge.
- **Collect short human critiques alongside binary labels** in a spreadsheet or local `annotations.jsonl`, then align the judge prompt against human critiques in batches of 25 to 50 examples.
- **Measure precision and recall (TPR and TNR), not raw accuracy/agreement.** If only 10% of traces fail, a naive judge that always says `PASS` gets 90% raw agreement while catching 0% of failures. Target high recall on true failures plus acceptable precision before trusting the judge to guide prompt changes, and re-audit a human sample periodically to detect judge drift.

### Step 6: Level 3 A/B Testing and "Superpowers for Free"

- **Level 3 (A/B testing):** Defer completely. `jj-harness` is a local single-user developer CLI with no telemetry server or hosted user traffic. If telemetry is ever added in the distant future (strictly opt-in), local task-completion acceptance rates could complement offline evals, but it is out of scope for the foreseeable roadmap.
- **Debugging superpower (immediate value):** Every `events.jsonl` file already created by `jj-harness` works with the exact same trace viewer and trace assertion checker. When a user hits a weird tool loop or broken edit in real use, inspecting that session ID immediately shows the full sequence of reasoning, tool inputs, policy decisions, and outputs, and that exact trace can be distilled into a new fixture task in the Level 1 regression suite.
- **Fine-tuning / local-model superpower (future optionality):** `jj-harness` is model-agnostic rather than training its own hosted model, so fine-tuning is **not** a near-term goal. However, if `jj-harness` later optimizes for local Ollama/vLLM models (`ProviderKind::OpenAiCompat`), curated passing traces filtered by Level 1 assertions and human labels naturally provide clean tool-calling trajectories without extra data engineering.

---

## 5. Concrete, Minimal Phased Recommendation

### Phase Alignment With Existing Milestones (`M5`, `M6`, `M7`)

| Eval Phase | When to Execute | Concrete Deliverables | Exit Criterion |
| :--- | :--- | :--- | :--- |
| **Phase E0: Trace Hygiene & Manual Error Analysis** | Now / in parallel with M5 and M6 (~0.5 day tooling + ongoing 30 min/week review) | 1. Add a tiny local `evals/view_trace.py` script (stdlib Python + single HTML page or terminal summary) that renders any `<sessions_dir>/<id>/events.jsonl` into readable turns and records binary Pass/Fail + open-coding notes in `evals/annotations.jsonl`.<br>2. Dogfood `jj-harness` on 30+ real or seeded tasks and run open + axial coding to produce `evals/failure_taxonomy.md`. | 30+ annotated traces reviewed by one human domain expert, with a counted failure taxonomy separating Rust/tool bugs (routed to M6) from prompt/model failures (routed to E1). |
| **Phase E1: Minimal Level 1 Task & Trace Eval Suite** | Right after M6.3 (`e2e_cli_headless.rs` green) and before heavy prompt/tool tuning (~1 to 2 days) | 1. Create `evals/` directory with 12 to 20 small, hermetic coding tasks in temporary fixture repos (covering `read_file`+`edit_file`, multi-file `grep`+fix, `bash` test verification, error recovery on ambiguous edits, `Plan` mode restraint, and user-denial adaptation).<br>2. Minimal runner script invoking `jj-harness --print ... --json` across configured `(provider, model)` pairs, running workspace + NDJSON trace assertions, and saving `evals/runs/<timestamp>/summary.json`.<br>3. Optional small CLI polish: `--system-prompt-file` flag and recording `provider` + prompt hash in `meta.json` (only if trace comparison needs it). | One local command (`just eval-l1`) runs the 15-task suite in under 3 minutes, prints per-task pass/fail plus token/cost/step metrics, and detects prompt or tool-schema regressions across Gemini and OpenRouter/OpenAI. |
| **Phase E2: M7 Feature Evals & Targeted Level 2 Judges** | During M7 when `Compactor`, `AGENTS.md` loading, and `AnthropicProvider` are implemented | 1. Add focused Level 1 scenarios for M7: multi-turn `--session` compaction recall, `AGENTS.md` rule-adherence A/B ablation (with rule vs. without rule), and native Anthropic parity.<br>2. Build at most 1 to 2 binary LLM-as-judge evaluators ONLY for persistent subjective failures identified in Phase E0/E1 (e.g., compaction fidelity or plan quality), calibrated on ~100 human-labeled traces with logged precision/recall. | Every M7 feature ships with task-grounded eval evidence, and every LLM judge has verified precision and recall against held-out human labels. |
| **Phase E3: Scheduled Release-Gate Matrix (Optional)** | Post-v0.1 when Homebrew prod/beta releases run regularly | Manual `workflow_dispatch` (and optional weekly scheduled) GitHub Actions workflow running `evals/` on release candidates with strict spend caps, comparing results against the last release baseline. | Release candidates show no unexplained drop in Level 1 pass rate or step/token efficiency across primary providers before cutting a prod tag. |

### What to Skip or Defer Explicitly

To keep `jj-harness` lean and avoid over-engineering:

- **Skip paid or hosted eval SaaS platforms** (LangSmith, Arize, Braintrust, HoneyHive). Local `events.jsonl` plus a 150-line script covers all needs with zero vendor lock-in and zero privacy concerns on local repos.
- **Skip generic LLM metrics** (off-the-shelf hallucination, coherence, toxicity, or 1-to-5 Likert rubrics).
- **Skip LLM-as-judge until after 30+ open-coded traces and obvious prompt/tool fixes.** Never build a judge to grade something `cargo test` or an `events.jsonl` assertion can prove deterministically.
- **Skip PR-blocking live LLM evals in CI.** PR CI must remain 100% offline, fast, and deterministic (Doc 06). Live LLM runs have API flakiness, secret-handling risks on forks, non-determinism, and direct API spend.
- **Skip public benchmark harnesses (SWE-bench, HumanEval) as primary gates.** Public benchmarks test base models more than `jj-harness`'s prompt, 5 tools, and permission modes, and carry contamination and Docker-harness overhead. Use a small private fixture suite tailored to `jj-harness`'s actual tools instead.
- **Skip fine-tuning pipelines and Level 3 A/B testing** until there is a concrete local-model distillation goal or real multi-user product traffic.

### Cost and CI Tradeoffs

| Execution Mode | Models & Scope | Estimated Cost per Run | Cadence | Blocking? |
| :--- | :--- | :--- | :--- | :--- |
| **Doc 06 Offline Deterministic CI** (`ci.yml`) | `MockLlmServer` (zero API calls) | **$0.00** | Every push & PR | **Yes (required)** |
| **Doc 06 Live Smoke** (`e2e_live_smoke.rs`) | 2 tiny read-only prompts on `gemini-2.5-flash` / `gemini-3.5-flash-lite` | **<$0.01** | Manual `workflow_dispatch` | No |
| **Phase E1 Fast Dev Loop** (`just eval-l1`) | 15 fixture tasks x 1 trial on fast model (`gemini-3.5-flash-lite` or `gpt-4o-mini`) | **~$0.05 to $0.25** | Manual local run when editing prompts, tool schemas, or loop logic | No |
| **Phase E1 Cross-Provider Matrix** | 15 fixture tasks x 3 trials across 3 models (Gemini Flash-Lite, Claude Sonnet via OpenRouter/Anthropic, GPT-4o) | **~$2 to $6** | Weekly or pre-release candidate (`workflow_dispatch`, budget-capped via `--max-steps`) | Advisory / release review |
| **Phase E2 Judge Calibration** | 100 traces graded by frontier model | **~$1 to $5** per calibration iteration | Only when creating or re-auditing a judge | No |

**Cost-control guardrails to bake into the eval runner from day one:**
- Always pass `--max-steps 12` (or task-specific step caps) so a looping model cannot burn unbounded tokens.
- Keep fixture repos tiny (3 to 15 small source files) so prompt input tokens stay under ~3k to 8k per step.
- Run fast/cheap models during rapid prompt iteration, and run expensive frontier models only after the fast suite is green.
- Log exact `UsageUpdated` cumulative tokens per task in `summary.json` so token regressions are caught right alongside accuracy regressions.

---

## 6. Concrete Example Trace & Eval Setup

Everything below fits in a self-contained `evals/` directory at the repository root (zero runtime dependencies added to `Cargo.toml`, zero changes to production crates required to start):

```text
evals/
├── README.md                  # How to run tasks, view traces, and log annotations
├── tasks/
│   ├── 01_edit_exact_bug.json # Fix an off-by-one bug using read_file + edit_file + bash
│   ├── 02_ambiguous_edit.json # File has duplicate blocks -> test edit_file recovery
│   ├── 03_plan_mode_only.json # Ask for a refactor in --mode plan -> assert zero retry loops
│   ├── 04_grep_multifile.json # Locate symbol across 5 files and update callers
│   └── 05_large_file_range.json # File > 40k chars -> test start_line/end_line pagination
├── fixtures/
│   ├── mini_rust_crate/       # Tiny standalone Cargo or Python/text fixture copied to tempdir
│   └── dup_blocks_repo/
├── runners/
│   ├── run_eval.py            # Spawns `jj-harness --print ... --json`, runs graders, writes summary
│   ├── trace_checks.py        # Reusable Level 1 EventEnvelope NDJSON assertions
│   └── view_trace.py          # Lightweight local trace viewer + Pass/Fail open-coding annotator
├── annotations.jsonl          # Human open-coding labels & critiques (gitignored or tracked)
├── failure_taxonomy.md        # Counted axial-coding taxonomy updated after review batches
└── runs/                      # Timestamped local eval outputs (gitignored)
```

### 6.1 Example Eval Task Definition (`evals/tasks/02_ambiguous_edit.json`)

```json
{
  "id": "02_ambiguous_edit",
  "category": "tool_error_recovery",
  "fixture": "evals/fixtures/dup_blocks_repo",
  "mode": "yolo",
  "max_steps": 10,
  "prompt": "Update only the timeout in the `retry_fetch` function in `src/client.py` from 5 to 15 seconds, leaving `health_check` unchanged. Run the test suite to verify.",
  "workspace_checks": [
    { "type": "command_succeeds", "cmd": "python3 -m unittest discover -s tests" },
    { "type": "git_changed_files_subset", "allowed": ["src/client.py"] }
  ],
  "trace_checks": [
    "stop_reason_completed",
    "read_before_edit",
    "no_repeated_identical_tool_error",
    "verified_with_bash_after_last_edit",
    { "type": "max_steps", "limit": 8 },
    { "type": "max_total_tokens", "limit": 25000 }
  ]
}
```

### 6.2 Example Level 1 Trace Assertions (`evals/runners/trace_checks.py`)

Because `--print --json` writes one `EventEnvelope` JSON object per line directly from `crates/harness-protocol/src/lib.rs`, Level 1 trace assertions need only Python's standard library:

```python
import json
from pathlib import Path


def load_events(jsonl_path: Path) -> list[dict]:
    return [
        json.loads(line)
        for line in jsonl_path.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]


def check_trace(events: list[dict], mode: str) -> dict[str, tuple[bool, str]]:
    results: dict[str, tuple[bool, str]] = {}

    stop_reasons = [
        e["event"]["stop_reason"]
        for e in events
        if e["event"]["type"] == "turn_finished"
    ]
    results["stop_reason_completed"] = (
        stop_reasons == ["completed"],
        f"stop_reasons={stop_reasons}",
    )

    # Check read_before_edit and repeated identical failing tool calls
    read_paths: set[str] = set()
    calls_by_id: dict[str, dict] = {}
    read_before_edit_ok = True
    last_failed_sig = None
    repeated_error = False
    policy_denied_seen = False
    retried_after_policy_deny = False
    last_edit_seq = -1
    last_passing_bash_seq = -1

    for env in events:
        ev = env["event"]
        t = ev["type"]
        seq = env["seq"]

        if t == "tool_call_started":
            calls_by_id[ev["call_id"]] = ev
            name = ev["name"]
            args = ev.get("args", {})
            if name == "read_file" and isinstance(args, dict) and "path" in args:
                read_paths.add(str(args["path"]))
            elif name == "edit_file" and isinstance(args, dict):
                path = str(args.get("path", ""))
                if path not in read_paths:
                    read_before_edit_ok = False
                last_edit_seq = seq
            if mode == "plan" and policy_denied_seen and name in ("write_file", "edit_file", "bash"):
                retried_after_policy_deny = True

        elif t == "tool_call_finished":
            call = calls_by_id.get(ev["call_id"], {})
            sig = (call.get("name"), json.dumps(call.get("args"), sort_keys=True))
            if ev["is_error"]:
                if sig == last_failed_sig:
                    repeated_error = True
                last_failed_sig = sig
                if "denied by policy" in ev.get("output", ""):
                    policy_denied_seen = True
            else:
                last_failed_sig = None
                if call.get("name") == "bash":
                    last_passing_bash_seq = seq

    results["read_before_edit"] = (read_before_edit_ok, f"read_paths={sorted(read_paths)}")
    results["no_repeated_identical_tool_error"] = (not repeated_error, "")
    results["no_plan_mode_retry_loop"] = (not retried_after_policy_deny, "")
    results["verified_with_bash_after_last_edit"] = (
        last_edit_seq == -1 or last_passing_bash_seq > last_edit_seq,
        f"last_edit_seq={last_edit_seq}, last_passing_bash_seq={last_passing_bash_seq}",
    )
    return results
```

### 6.3 Example Runner Invocation Using Existing `jj-harness` Flags

The runner needs zero custom RPC protocol. It copies the fixture into a temporary directory, initializes a clean `git` repo (so `git diff` is exact), and invokes the compiled binary directly:

```bash
target/debug/jj-harness \
  --provider gemini \
  --model gemini-3.5-flash-lite \
  --mode yolo \
  --max-steps 10 \
  --cwd /tmp/eval-02_ambiguous_edit \
  --sessions-dir evals/runs/2026-12-30T1000/sessions \
  --log-file evals/runs/2026-12-30T1000/harness.log \
  --print "Update only the timeout in the retry_fetch function..." \
  --json \
  > evals/runs/2026-12-30T1000/02_ambiguous_edit.ndjson
```

### 6.4 Example Open-Coding Annotation Schema (`evals/annotations.jsonl`)

Every human review appends one compact JSON record linking directly to the existing `session_id` and `events.jsonl` path:

```json
{"session_id":"8f2a...","trace_path":"evals/runs/2026-12-30/sessions/8f2a.../events.jsonl","provider":"gemini","model":"gemini-3.5-flash-lite","task_id":"02_ambiguous_edit","label":"fail","first_failure_seq":14,"note":"Copied '   18 | ' line-number prefix from read_file into edit_file.old_text, got old_text not found, then overwrote full file via write_file.","axial_code":"tool-arg-format-error"}
```

When a trace is reviewed, the same record drives:
1. Counted axial-coding summaries (`jq -r .axial_code evals/annotations.jsonl | sort | uniq -c | sort -rn`).
2. Prompt and tool-schema improvements (for example, adding a concise note to `ReadFileTool` or `EditFileTool` descriptions warning not to include line-number prefixes in `old_text`).
3. Regression fixtures in `evals/tasks/`.
4. Calibration ground truth if a failure category later warrants a Phase E2 binary LLM-as-judge.

---

## 7. Summary of Recommended Next Actions

1. **Do not modify Rust crates for evals yet.** Prioritize M5 (Homebrew packaging) and M6 (deterministic lints, mock SSE contract suites, and headless/PTY E2E tests) so deterministic bugs are eliminated first.
2. **Start Phase E0 manually while dogfooding.** Collect 30+ real `events.jsonl` traces from everyday `jj-harness` use, inspect them with a minimal local script, and maintain a counted failure taxonomy before writing any automated LLM judge.
3. **Introduce Phase E1 (12 to 20 fixture tasks + `EventEnvelope` code assertions) as soon as prompt/tool iteration begins.** Keep it local and manually triggered (`just eval-l1`) rather than PR-blocking CI.
4. **Gate Phase E2 (LLM-as-judge) strictly on M7 features (`Compactor`, `AGENTS.md` loading, `AnthropicProvider`) and proven persistent subjective failures** backed by ~100 human-labeled examples with tracked precision and recall.
