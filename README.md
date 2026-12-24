<h1 align="center">jj-harness</h1>

<p align="center"><strong>jj-harness</strong> is a minimal, modular AI coding agent harness written in Rust.</p>

<p align="center">
  <img src=".github/jjharness-ss-response.png" alt="jj-harness screenshot" width="80%" />
</p>

It separates the wire protocol (`harness-protocol`), agent runtime/tools/providers (`harness-core`), and CLI frontend (`harness-cli`) into a Cargo workspace. Supports streaming headless runs (`--print`, `--json`), persistent JSONL sessions, workspace tools (`read_file`, `write_file`, `edit_file`, `bash`, `grep`), permission modes (`plan`, `ask`, `auto-edit`, `yolo`), and multiple LLM backends (Gemini, OpenAI, OpenRouter, and OpenAI-compatible endpoints such as Ollama/vLLM).

## Install

Requires Rust 1.75+.

Clone the repository and install the `jj-harness` binary with Cargo:

```bash
git clone https://github.com/DrCesar/jj-harness.git
cd jj-harness
cargo install --path crates/harness-cli
```

Or run directly from the workspace without installing:

```bash
cargo run -p harness-cli -- --help
```

## Quick Start

Set an API key (`GEMINI_API_KEY`, `OPENROUTER_API_KEY`, or `OPENAI_API_KEY`) and run a prompt:

```bash
GEMINI_API_KEY=... jj-harness --print "Summarize this repository"
```

Run `jj-harness --help` for provider, model, session, and permission mode flags.
