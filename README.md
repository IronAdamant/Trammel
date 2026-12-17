# Trammel

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![npm](https://img.shields.io/npm/v/%40iron_adamant%2Ftrammel)](https://www.npmjs.com/package/@iron_adamant/trammel)

**A safe planner, isolated test verifier, and handoff notebook for AI coding assistants working on multi-file changes.**

---

## Why Trammel Exists (Plain-English Overview)

### The problem
When an AI coding assistant tackles a big change that spans multiple files, three things routinely go wrong:
1. **Editing in the wrong order:** It modifies downstream code or tests before the core pieces are ready, creating cascading confusion.
2. **Trusting broken or misleading test runs:** An assistant might claim *"tests passed"* when the test command accidentally ran zero tests, skipped failing ones, passed even before the bug was fixed, or only passed because of untracked leftovers in its working folder.
3. **Getting stuck in messy retry loops:** After two failed attempts, an assistant piles band-aid edits on top of broken code — or reaches for dangerous Git resets that wipe out unrelated work — and loses all context when handing off to the next session.

### How Trammel fixes it
Trammel gives AI coding assistants a disciplined workflow for planning, proving, and handing off changes — without calling any external AI models itself:

- **Dependency-ordered plans:** Give Trammel a goal and it figures out which files need to change, in what order (code first, then tests), and even estimates how much reading context each step requires so a lead can size work for sub-agents.
- **Clean-room test verification & receipts:** Before anyone pushes or merges, Trammel copies the exact project state into an isolated temporary folder, runs the test suite, verifies that real tests actually executed (never silently passing on zero tests or skipped suites), and saves a tamper-evident **receipt** proving that exact code passed.
- **Proof that a bug fix actually fixes the bug:** In fix-verification mode, Trammel first proves the test fails on the original code, then proves it passes with the fix applied — catching hollow tests that would have passed either way.
- **Surgical rollbacks & concise failure handoffs:** When an attempt fails, Trammel records a compact, structured summary of what went wrong and safely undoes *only* the files touched by that step — never wiping unrelated edits — and escalates automatically if retries stop making progress.
- **Smooth multi-agent handoffs:** Plans, constraints, known-bad approaches, step claims, and winning recipes live right in `.trammel/`, so another agent or tomorrow's session picks up cleanly without redoing work.

> Trammel is a tool **for** AI assistants, not a tool that calls AI models. It never writes code itself; it gives the assistant a structured plan, a safe sandbox, and honest receipts.

![Trammel Plan & Explore Demo](docs/demo-plan-explore.png)

### Everyday examples

1. **Before pushing a commit:** An assistant asks Trammel *"Does `HEAD` pass?"* Trammel checks out that exact commit into an isolated copy (leaving your working tree untouched), runs the tests, verifies real test counts, and stores a receipt so a reviewer can verify it instantly without re-running the suite.
2. **Multi-file feature refactor:** A lead agent calls `start_plan` for *"add retries to the HTTP client"* and gets an ordered list of files, dependencies, tests, and estimated token budgets per step — then lets multiple agents claim non-overlapping steps safely.
3. **Safe recovery from a bad attempt:** A worker agent's approach breaks tests. Instead of running a risky full-repo reset or leaving half-broken edits behind, `rollback_step` cleanly reverts only that step's files while keeping other developers' uncommitted work intact, and `record_attempt` saves a concise failure capsule so the next attempt doesn't repeat the same dead end.
4. **Preventing cross-team contract breaks:** When a later stage discovers a mismatch in a shared interface contract, `emit_seam_defect` cleanly reopens the upstream step once and escalates cleanly if the same seam breaks twice.

### Key benefits
- **Honest test proof:** Refuses zero-test "passes", reports skipped tests clearly (passing by default, or failing under `strict_skips: true` / `--strict-skips`), proves bug fixes causally, and caches exact-tree receipts.
- **Safe by design:** Never runs destructive whole-repo resets; read-only calls leave untouched repositories completely clean with zero `.trammel/` files created.
- **Zero supply-chain risk:** One self-contained Rust executable with zero third-party dependencies and zero network access.
- **15 languages supported:** Python, TypeScript, JavaScript, Go, Rust, C/C++, Java/Kotlin, C#, Ruby, PHP, Swift, Dart, and Zig.

*Looking for the architecture, MCP tool groups, JSON schemas, or CLI commands? See the [Technical Reference](#technical-reference) below. Are you an AI coding agent working in or with this repository? Start with [AGENTS.md](AGENTS.md).*

---

## Technical Reference

Trammel (`v4.7.0`) is the **multi-file decomposition, isolated verification, causal receipt, failure-capsule/rollback, and seam-defect engine** in the IronAdamant suite. It ships as one std-only Rust binary (`trammel`, `trammel-mcp`) with **zero third-party dependencies** (`[dependencies]` empty; `Cargo.lock` contains strictly 1 package) and no network access.

> **For AI coding agents:** See [AGENTS.md](AGENTS.md) for the single-file repo guide, module map, invariants, schemas, and commands; [SYSTEM_PROMPT.md](SYSTEM_PROMPT.md) and [docs/LLM_CONTRACT.md](docs/LLM_CONTRACT.md) for client prompts and JSON contracts.

### What an agent gets

| Call | What it saves the agent |
|---|---|
| `start_plan` / `decompose` | One call returns the files a goal touches, code in dependency order and then tests, each with a role, goal relevance, and `read.tokens` budget. Name files in the goal (or pass `files`) to seed from them plus direct neighbors; optionally attach frozen `seam_contracts` (`seam_refs`) on wave steps. |
| `verify_step` | "Does this commit pass?" with no plan and no prior store setup needed: `ref: "HEAD"` tests a clean checkout of the commit (including on a named or linked worktree via `project_root` / `worktree_root`), creating the store automatically on first run; omitting `ref` tests the working tree — always in an isolated copy (`<temp>/trv/...`), never mutating your tree. `verify_fix: true` runs two-phase causal proof (`PRE_FIX_RED` on clean `base_ref` → `POST_FIX_GREEN` on the patched tree, rejecting passing base tests as `NON_CAUSAL_TEST_FAIL` and compile/dependency errors on the base as `BASE_BUILD_FAILED` — "the base could not be built"); `preflight_uncommitted: true` refuses detached-HEAD worktrees or `ref` checkouts. Every run emits a 5-state `tool_ledger`, parses `test_counts` (`executed`/`passed`/`failed`/`skipped`: 0 executed tests fail; skipped tests pass unless `strict_skips: true` / `--strict-skips`, reporting `skipped`, up to 10 names in `skipped_tests`, and `skipped_more`; non-runner output uses exit code and says `"no test counts recognised"`), and stores a receipt returning `receipt_id`, `evidence`, and a ready-to-paste `verified_line` (`verified: ... \| evidence: ...`) for hand-backs. |
| `record_attempt` / `rollback_step` | Saves exact pre-attempt file bytes (under `.trammel/snapshots/`) and git index entries for each file in a step's declared `files` (`phase: "start"`). `rollback_step` restores ONLY files changed during the attempt back to those saved bytes (returning pre-attempt dirty files to their dirty bytes, never to HEAD), restores git index entries, and deletes ONLY regular files created during the attempt (never deleting pre-existing untracked files or directories, and never running `git restore`/`reset`/`clean`). With no open start snapshot it changes nothing and explains how to take one. Records validated `<=12`-line `FailureCapsule` entries on failure and stops the next `phase: "start"` after a second failure until all three progress checks (`state_advanced`, `hypothesis_falsified`, `structurally_different`) are answered `true`. |
| `emit_seam_defect` | Emits a cross-wave `SEAM_DEFECT_SIGNAL` against frozen seam contracts attached via `start_plan`, reopening affected upstream steps once (`reopen_count <= 1`) and halting with `HALT_ESCALATE` on a second signal for the same `seam_id`. |
| `find_receipt` | "Did suite X pass on commit Y?" without running anything: returns matching receipts (pass/fail, timestamp, environment match, evidence pointer). |
| `get_plan` / `resume` / `add_note` | Saved plan state, step claims, last verify outcomes, and handoff notes; `resume` identifies `next_step` (first step without a passing verify). |
| `add_constraint` / `get_constraints` | Persistent rules and known-bad approaches surfaced to every later agent before editing. |
| `claim_step` / `available_steps` / `record_steps` | Multi-agent step coordination with 10-minute claim TTLs. |
| `complete_plan` / `get_recipe` | `complete_plan` with `verify: true` and `note` verifies, leaves a handoff note, closes the plan, and saves the strategy as a similarity-matched recipe (`explore` / `list_strategies` use live stored `trajectories` win rates). |

### Install

```bash
npm i -g @iron_adamant/trammel        # puts trammel and trammel-mcp on PATH
npx -y @iron_adamant/trammel mcp      # or run the MCP server directly
```

Without npm, from a GitHub Release: `sh install.sh` (Linux/macOS, `~/.local/bin`) or `install.ps1` (Windows, `%LOCALAPPDATA%\trammel\bin`). From source: `cargo build --release --locked` produces `target/release/trammel` and `target/release/trammel-mcp`.

### Connect an MCP client

**Claude Code:**

```bash
claude mcp add trammel -- npx -y @iron_adamant/trammel mcp
```

**JSON config (Cursor, Claude Desktop, Windsurf, Cline, etc.):**

```json
{
  "mcpServers": {
    "trammel": {
      "command": "npx",
      "args": ["-y", "@iron_adamant/trammel", "mcp"]
    }
  }
}
```

The server speaks stdio MCP (protocols `2026-07-28`, `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`) and targets its working directory by default (`project_root` overrides per call). `tools/list` shows **16 primary** tools with full input schemas. Set `TRAMMEL_MCP_SURFACE=all` to list **all 39** tools, including the multi-agent, rollback, failure-capsule, and seam-defect tools.

### Tool groups

Every tool belongs to one group. Agents choose groups per project in `AGENTS.md` (or `GEMINI.md` fallback when `AGENTS.md` is absent); operators can override with `TRAMMEL_TOOLS` and `TRAMMEL_DISABLE`. Groups affect the MCP listing only; the CLI is unaffected.

| Group | Tools | Overlaps with |
|---|---|---|
| `core` (always on) | `start_plan`, `decompose`, `get_plan`, `resume`, `complete_plan`, `status` | |
| `plan` | `explore`, `list_plans`, `update_plan_status`, `merge_plans`, `export_plan`, `record_steps`, `history`, `estimate`, `list_strategies`, `emit_seam_defect` | |
| `verify` | `verify_step`, `verify_plan`, `job_status`, `cancel_job`, `find_receipt`, `record_attempt`, `rollback_step` | Chisel `start_job` / `job_status` |
| `recipes` | `save_recipe`, `get_recipe`, `list_recipes` | |
| `constraints` | `add_constraint`, `get_constraints`, `deactivate_constraint`, `resolve_failure`, `failure_history` | |
| `locks` | `claim_step`, `release_step`, `available_steps` | Chisel locks, CoordinationHub leases |
| `notes` | `add_note` | Wikifier journal notes |
| `maintenance` | `prune_recipes`, `prune_plans`, `validate_recipes`, `usage_stats` | |

- `TRAMMEL_TOOLS`: comma-separated groups and/or tool names to expose (plus `core`); `all` exposes all 39 and replaces `TRAMMEL_MCP_SURFACE`.
- `TRAMMEL_DISABLE`: comma-separated groups and/or tool names to hide, applied after `TRAMMEL_TOOLS` (`core` cannot be disabled).
- Unknown names or `core` in env vars exit 2 at startup; invalid `AGENTS.md`/`GEMINI.md` lines warn in `initialize` and `status` and are ignored.
- Precedence per key: env var beats file line, file line beats default.

```json
{
  "mcpServers": {
    "trammel": {
      "command": "npx",
      "args": ["-y", "@iron_adamant/trammel", "mcp"],
      "env": {"TRAMMEL_DISABLE": "locks,notes"}
    }
  }
}
```

### Choosing groups

Add a `trammel:` line in the first `agent-tools` block of the project's root `AGENTS.md` (or `GEMINI.md` fallback when `AGENTS.md` is absent). Trammel re-reads it on every request and sends `notifications/tools/list_changed` without restarting:

````markdown
```agent-tools
trammel: disable locks, notes
```
````

| Group | For | Turn it off when |
|---|---|---|
| `core` | `start_plan`, `get_plan`, `resume`, `complete_plan`, `decompose`, `status` | Never (always on). |
| `plan` | Alternative orderings, plan lists, merging, export, estimates, `emit_seam_defect` | You only start, read, and complete plans. |
| `verify` | Running tests on a clean copy, receipts, `record_attempt`, `rollback_step` | You run tests yourself every time. |
| `recipes` | Reusing strategies that worked for similar goals | Work is one-off and nothing repeats. |
| `constraints` | Rules and failure history every agent reads | The project keeps rules elsewhere. |
| `locks` | Step claims for multi-agent coordination | Single agent, or CoordinationHub manages leases. |
| `notes` | Handoff notes on a plan | Single session, or handoffs go via Wikifier/CoordinationHub. |
| `maintenance` | Pruning old plans/recipes, usage counts | Almost always; enable to clean a long-lived store. |

`tools/list` golden envelope sizes: default primary 20,665 bytes (`tests/goldens/mcp_default_primary.jsonl`); `TRAMMEL_MCP_SURFACE=all` 41,166 bytes (`tests/goldens/mcp_default_all.jsonl`).

### Key capabilities

- **Pre-attempt byte snapshots, safe rollback, and stagnation enforcement (`src/snapshot.rs`, `src/capsule.rs`, `src/attempt_tools.rs`):** `record_attempt` (`phase: "start"`) saves exact file bytes and git index entries; `rollback_step` restores only files changed during the attempt back to their pre-attempt bytes and deletes only newly created regular files, leaving pre-existing dirty and untracked files intact. After a second failure, `record_attempt` refuses the next `phase: "start"` until all three progress checks are answered `true`.
- **Cross-wave `SEAM_DEFECT_SIGNAL` & frozen seam refs (`src/seam.rs`):** `start_plan` attaches frozen `seam_contracts` as `seam_refs`; `emit_seam_defect` reopens upstream steps at most once (`reopen_count <= 1`) before `HALT_ESCALATE`.
- **Two-phase causal `verify_fix` & detached-worktree guard (`src/verify_fix.rs`, `src/gitref.rs`):** Verifies a real failing test on clean `base_ref` before a pass on the patched tree (rejecting passing base tests as `NON_CAUSAL_TEST_FAIL` and base compile/dependency failures as `BASE_BUILD_FAILED` — "the base could not be built"), and refuses detached HEADs when `preflight_uncommitted: true`.
- **Test counting, skipped tests & 5-state `tool_ledger` (`src/testcounts.rs`, `src/testskip.rs`, `src/ledger.rs`):** Parses `executed`/`passed`/`failed`/`skipped` across Cargo/libtest, pytest, unittest, Go, Jest, and TAP; fails on 0 executed tests; passes when tests are skipped unless `strict_skips: true` (`--strict-skips`), reporting `skipped`, `skipped_tests` (up to 10 names), and `skipped_more`; non-runner output uses exit code and says `"no test counts recognised"`.
- **Zero-setup worktree verification, stored trajectories, read-side non-creation & lock-free git:** `verify_step` works on a named or linked worktree with no plan and no prior store, returning `receipt_id`, `evidence`, and a ready-to-paste `verified_line`; read-only tools never create `.trammel/`; every `git` spawn passes `--no-optional-locks` and `GIT_OPTIONAL_LOCKS=0`; `16 primary` / `all 39` tools.

### Typical agent loop & CLI quickstart

**MCP loop (5 calls for a 3-step plan):**
1. `get_constraints` + `get_recipe` for prior knowledge.
2. `start_plan` with the goal (keep `plan_id` and step `id`s; missing named files become `create` steps).
3. Per step: edit, then `verify_step` with changed files, `plan_id`, and `step_id` (repeat until pass; inspect `failed_tests`, `left_behind`, `tool_ledger`).
4. Before push: `verify_step` with `ref: "HEAD"` for a clean commit receipt (`find_receipt` lets reviewers check it without re-running).
5. `complete_plan` with `verify: true` and `note` to verify, hand off, close, and save a recipe in one call.

**CLI (one JSON object on stdout; add `--human` for indented output):**

```bash
trammel doctor                                            # store path, languages, next steps
trammel ready --json                                      # one line: ready, state, summary, fix
trammel verify_step --ref HEAD --test_cmd "cargo test"    # clean checkout verify + receipt
trammel find_receipt --ref HEAD                           # lookup receipt without running tests
trammel decompose --goal "add retries to the HTTP client" --project-root .
trammel start_plan --goal "add retries to the HTTP client" --summary_only true
trammel get_plan --plan_id 1
trammel "refactor auth module" --dry-run                  # plan only, nine orderings
trammel "fix tests" --test-cmd pytest -x -q               # plan + verify per ordering
trammel migrate                                           # one-way read-only import of legacy trammel.db
```

### How it works & configuration

1. **Decompose:** Parses imports and symbols across 15 languages (vendored stele-context syntax core for Python + lossless `src/lang/code.rs` + hand-written extractors + `data/patterns.json` implicit rules), sorts code before tests, and scores goal relevance + `read.tokens`.
2. **Explore:** Generates nine dependency-valid beam orderings (bottom-up, top-down, risk-first, etc.) scored with stored trajectory win rates.
3. **Verify:** Maintains an incremental per-project verification copy at `<temp>/trv/<8 hex>/<slot>/t` with dedicated `CARGO_TARGET_DIR` (`.../<slot>/b`; `TRAMMEL_VERIFY_CACHE` overrides; Windows path-length guard warns at 240 and refuses past 259 with `path_too_long`). Uses a temporary git index + `checkout-index` for `ref` runs without touching your repo's index/HEAD/worktrees; kills the whole OS process group on exit/timeout/cancel (`src/killtree.rs`).
4. **Constrain & Remember:** Persists rules, failures, capsules, seam contracts, receipts, and recipes in `.trammel/` under a file lock.

Optional `.trammel.json` (or `[tool.trammel]` in `pyproject.toml`):

```json
{
  "default_scope": "src/",
  "focus_keywords": ["auth", "login"],
  "max_files": 50,
  "test_cmd": ["cargo", "test"],
  "verify_timeout_s": 600
}
```

### Benchmarks

Measured in `bench/recorded_rust.json` (Linux 6.12.94 x86_64, 4 vCPU Xeon, 15.6 GB, rustc 1.99.1, 2026-11-03; rich 13.9.4 and flask 3.1.0 sample corpora; medians in ms). CI enforces startup floors via `examples/bench_gate.rs` (20 / 20 / 25 ms vs <1 ms medians) and Mann-Whitney regression testing via `cargo test --lib benchstat`.

| Benchmark | Rust median (ms) |
|---|---:|
| CLI `--version` / `--help` | 0.70 / 0.71 |
| CLI dry-run rich / flask / trammel-src | 19.89 / 10.41 / 11.87 |
| MCP primary `initialize` / `tools/list` | 0.94 / 0.10 |
| MCP all `initialize` / `tools/list` | 0.94 / 0.32 |
| MCP status (empty store) / estimate rich | 0.16 / 1.01 |
| MCP decompose rich / flask | 20.85 / 8.81 |
| MCP explore rich (3 beams) / start_plan rich | 20.29 / 20.60 |
| MCP get_plan / resume / complete_plan | 0.54 / 0.49 / 1.14 |
| MCP verify_step (rich import / Trammel unit tests) | 135.34 / 2767.64 |
| MCP VmHWM after full flow (MB) | 8.09 |

### Coming from Python 3.x

Trammel 3.15.3 was the last Python release (frozen, unsupported, and not part of this repository; notes in [docs/PYTHON_CHANGELOG.md](docs/PYTHON_CHANGELOG.md)). Use `trammel migrate` to import an old `trammel.db`. See [MIGRATION.md](MIGRATION.md) for every difference.

### Build, lint, test & repo checks

```bash
cargo fmt --check
cargo test --locked                       # library, CLI, MCP, doc-parity, and legacy guards
cargo clippy --locked --all-targets -- -D warnings
cargo run --example check_zero_deps       # Cargo.lock names strictly 1 package (trammel)
cargo run --example check_no_todos        # zero TODO / FIXME in src/
cargo run --example check_syntax_core     # vendored stele syntax core matches scripts/syntax_core_manifest.txt
cargo build --release --locked
cargo run --release --example bench_gate -- target/release/trammel
```

| Path | Contents |
|---|---|
| `src/` | Library and `trammel` / `trammel-mcp` binaries |
| `examples/` | Std-only Rust repo checks (`check_zero_deps`, `check_no_todos`, `check_syntax_core`) and `bench_gate` |
| `schemas/` | JSON result schema per MCP tool (all 39) |
| `data/patterns.json` | Implicit-edge rules, embedded at compile time |
| `tests/`, `parity/fixtures/` | Rust test suites, archetypes, and decompose goldens |
| `npm/`, `bench/` | npm wrapper + 6 platform packages; recorded Rust timings |

Trammel works standalone and composes cleanly at the MCP layer with [Stele Context](https://github.com/IronAdamant/stele-context), [Wikifier](https://github.com/IronAdamant/wikifier), and [Chisel](https://github.com/IronAdamant/Chisel).

### Documentation & license

- **[AGENTS.md](AGENTS.md)** — Single-file agent guide (architecture map, hard invariants, tool schemas, checks, gotchas)
- [SYSTEM_PROMPT.md](SYSTEM_PROMPT.md), [docs/LLM_CONTRACT.md](docs/LLM_CONTRACT.md), [MIGRATION.md](MIGRATION.md), [CHANGELOG.md](CHANGELOG.md)

MIT. See [LICENSE](LICENSE).
