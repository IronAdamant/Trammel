# Trammel: Agent Guide (`v4.7.0`)

Single-file reference for AI coding agents working **in** or **with** `Trammel`.

## Purpose & single-owner role in the IronAdamant suite

Trammel (`v4.7.0`) is the suite's **multi-file change planner, isolated clean-copy test verifier, causal receipt store, failure-capsule/rollback manager, and cross-wave seam-defect coordinator**. It ships as one std-only Rust binary (`trammel`, `trammel-mcp`) and npm package `@iron_adamant/trammel` (`npx -y @iron_adamant/trammel mcp`), with zero third-party dependencies and no network access.

- **Owns:** Dependency-ordered multi-file plans (`decompose`, `start_plan`, 9 `explore` beams, `read.tokens` budgeting), isolated test verification (`verify_step`, two-phase causal `verify_fix`), exact-tree `receipt` storage + `find_receipt` (Adsertio `evidence` pointers), `record_attempt` / safe path-scoped `rollback_step` (`FailureCapsule` + Stagnation Circuit Breaker), frozen `seam_contracts` / `emit_seam_defect`, constraints, recipes, and stored strategy trajectories.
- **Does NOT own:** Codebase search / symbol reference lookups (Stele Context), per-file wiki health & change journals (Wikifier), or test impact selection / R0-R2 blast-radius risk tiers (Chisel).
- Older Python releases (3.x and before) are frozen, unsupported, and not part of this repository; nothing here fetches, installs, runs, or compares against them. Never tag or publish from a task branch.

## Module & file architecture map

| Path | Responsibility |
|---|---|
| `src/lib.rs`, `src/cli.rs`, `src/mcp.rs`, `src/tools.rs`, `src/catalogue.rs` | Crate root, unified CLI/MCP dispatch (all 39 tools), JSON-RPC stdio server (threaded long calls), live tool descriptions & input schemas |
| `src/groups.rs`, `src/present.rs`, `src/ready.rs` | 8 tool groups (`AGENTS.md` / `GEMINI.md` fallback + `TRAMMEL_TOOLS` / `TRAMMEL_DISABLE`), Mem-Harness prefixing & disabled-tool hint filtering, `trammel ready --json` |
| `src/syntax/`, `src/lang/python/`, `src/lang/python_symbols/`, `src/lang/json.rs`, `src/lang/kind.rs`, `src/hash.rs`, `src/json.rs` | Vendored `stele-context` parser core (commit `244561a491ac4002b2c4bc94a3884091870a6d11`), checksum-verified by `scripts/syntax_core_manifest.txt` (`check_syntax_core`) |
| `src/lang/code.rs`, `symbols.rs`, `imports.rs`, `rust_mods.rs`, `analyze.rs`, `brackets.rs`, `mod.rs` | Lossless lexer for non-Python languages, hand-written extractors across 15 languages, `PyIndex` Python resolver, Rust module resolver |
| `src/planner.rs`, `src/score.rs`, `src/strategies.rs`, `src/implicit.rs` | Dependency decomposition, `create` step detection (`take_new_files`), 9 beam orderings using stored `trajectories`, implicit edges (`data/patterns.json`) |
| `src/harness.rs`, `src/workspace.rs`, `src/jobs.rs`, `src/killtree.rs`, `src/pathlen.rs` | Isolated verification copy (`<temp>/trv/...`), background job runner, OS process-group termination (Windows Job Object / Unix PGID), Windows 240/259 path-length guard |
| `src/verify_fix.rs`, `src/testfail.rs`, `src/ledger.rs`, `src/receipts.rs` | Two-phase causal `verify_fix` (`PRE_FIX_RED` → `POST_FIX_GREEN`), failure message & denominator-honesty (`executed`/`passed`/`skipped`) parser across 6 runners, 5-state `tool_ledger`, receipt storage & lookup |
| `src/capsule.rs`, `src/seam.rs` | `record_attempt`, safe path-scoped `rollback_step`, `<=12`-line `FailureCapsule` validation, Gen-2 Stagnation Circuit Breaker, frozen `seam_contracts` & `emit_seam_defect` (`reopen_count <= 1`) |
| `src/gitref.rs` | Clean commit checkout via temporary git index + `checkout-index`, `git_cmd()` wrapper enforcing `--no-optional-locks` + `GIT_OPTIONAL_LOCKS=0`, `PA-06` detached-HEAD detection |
| `src/store.rs`, `src/migrate.rs`, `src/config.rs`, `src/canon.rs`, `src/benchstat.rs` | Locked `.trammel/store` snapshot (`open_existing_shared` for `#153` zero-creation reads), read-only `trammel.db` migrator, `.trammel.json`, canonical JSON, Mann-Whitney benchmark regression rule |
| `schemas/<tool>.schema.json` | Result schema per MCP tool (all 39 tools required) |
| `examples/` | Std-only Rust guards: `check_zero_deps.rs`, `check_no_todos.rs`, `check_syntax_core.rs`, `bench_gate.rs` |
| `tests/section2_evolution.rs`, `tests/mcp_stdio.rs`, `tests/no_legacy.rs`, `tests/determinism.rs`, `tests/receipts.rs` | Section 2 contract tests, MCP stdio goldens, legacy Python prohibition, cross-OS decompose determinism, receipt parity |

## Hard invariants (never violate)

1. **Zero third-party crates & Rust-only:** `[dependencies]` stays strictly empty and no Python or non-Rust helper scripts are added. `cargo run --example check_zero_deps` fails if `Cargo.lock` lists any package other than `trammel` (strictly 1 package). No build script, no downloads.
2. **No TODOs in `src/`:** `cargo run --example check_no_todos` fails on any `TODO` or `FIXME` left in `src/`.
3. **Vendored syntax core integrity (`check_syntax_core`):** All 13 vendored files (`src/syntax/`, `src/lang/python/`, `src/lang/python_symbols/`, `src/lang/json.rs`, `src/lang/kind.rs`, `src/hash.rs`, `src/json.rs`) MUST match `scripts/syntax_core_manifest.txt` (`cargo run --example check_syntax_core`, and `--against <stele-dir>` when syncing).
4. **Read-side non-creation (`#153`):** Read-only tools MUST open storage via `Store::open_existing_shared` so calling read tools on an untouched repo creates zero `.trammel/` files or directories.
5. **Lock-free Git & zero destructive Git commands:** Every non-test Git subprocess in `src/` MUST go through `gitref::git_cmd` (which always sets `--no-optional-locks` and `GIT_OPTIONAL_LOCKS=0`). Production code MUST NEVER run `git reset --hard` or `git clean -fd` (enforced by `tests/section2_evolution.rs`).
6. **Doc, schema & manifest parity (`#190`):** Enforced by `tests/section2_evolution.rs` and `tests/no_legacy.rs`:
   - Every tool in `trammel::tools::all_names()` (39 total) MUST have `schemas/<tool>.schema.json`, a row in `src/tools.rs`, a group in `src/groups.rs`, schema/args in `src/catalogue.rs`, and appear in backticks in `README.md`.
   - Docs MUST report exact live counts (`16 primary` / `all 39` in `README.md`; `**39 tools**` and `primary surface is 16` in `AGENTS.md`) and contain zero stale pre-Section-2 tool-count phrases.
   - Manifests (`Cargo.toml`, `Cargo.lock`, `npm/*/package.json`, `server.json`) MUST agree on `CARGO_PKG_VERSION` (`4.7.0`).
   - Do not mention deleted legacy branch or tag names in any docs (`tests/no_legacy.rs`).
   - `src/groups.rs` unit tests read this repo's `AGENTS.md` directly and assert it contains ```` ```agent-tools ```` AND parses to `AgentLines::default()` — ALWAYS wrap the example `agent-tools` block inside a 4-backtick ```` ```markdown ```` fence!
7. **Deterministic goldens & startup floors:** `tests/determinism.rs` verifies `tests/goldens/test_farm_decompose.json` byte-identically across OSes; `bench_gate` enforces fixed startup floors (20 / 20 / 25 ms) and `benchstat` enforces Holm-adjusted Mann-Whitney (p < 0.05, non-overlapping 95% median CI, no percentage tolerance).

## Section 2 (`v4.7.0`) features & schemas

- **`record_attempt` & `rollback_step` (`src/capsule.rs`):**
  - Snapshots tracked vs. newly created files strictly within a step's declared `files` list.
  - Validates `FailureCapsule` (`<= 12` lines, fields: `attempt`, `failure_class`, `next_role`, `brief_attribution_checked: true`, `failing_command`, `error_signature`, `causal_fact`, `forbidden_dead_end`, `guardrail`, optional `target_scope`).
  - Evaluates the 3-Question Stagnation Circuit Breaker after Gen 2 failure and emits `HALT_ESCALATE` when progress stalls.
  - `rollback_step` restores scoped tracked files via `git --no-optional-locks restore --source=HEAD --staged --worktree -- <tracked>` and deletes only worker-created untracked files, leaving unrelated dirty files and pre-existing untracked files untouched.
- **`emit_seam_defect` & frozen `seam_contracts` (`src/seam.rs`):**
  - `start_plan` accepts optional `seam_contracts`, attached as frozen `seam_refs` on matching wave steps.
  - `emit_seam_defect` emits `SEAM_DEFECT_SIGNAL`, reopens affected upstream steps at most once (`reopen_count <= 1`), and halts with `HALT_ESCALATE` on a second signal for the same `seam_id`.
- **Two-phase causal `verify_fix` (`src/verify_fix.rs`) & `PA-06` guard (`src/gitref.rs`):**
  - `verify_step` with `verify_fix: true` runs Phase 1 on clean `base_ref` (`PRE_FIX_RED`), rejects tautological base passes as `NON_CAUSAL_TEST_FAIL`, then runs Phase 2 on the patched tree (`POST_FIX_GREEN`) into one causal receipt.
  - `preflight_uncommitted: true` fails closed in detached-HEAD worktrees or ref checkouts (`PA-06`).
- **Denominator honesty & 5-state `tool_ledger` (`src/testfail.rs`, `src/ledger.rs`):**
  - Parses `executed`, `passed`, and `skipped` counts across Cargo/libtest, pytest, unittest, Go, Jest, and TAP; fails closed on `executed == 0` or unexpected skips.
  - Emits uniform 5-state `tool_ledger` entries (`PASS`, `FAIL`, `NOT_INSTALLED`, `UNSUPPORTED_ENV`, `NOT_RUN`).
- **Stored trajectories & input validation:** `explore` and `list_strategies` consult persisted `trajectories` win rates; `edits` and `test_edits` reject non-array inputs with `bad_edit`.

## MCP surface & choosing groups

The Rust server advertises **39 tools**. `record_step` and `create_plan` return `tool_removed`. `verify_plan`, `record_attempt`, `rollback_step`, and `emit_seam_defect` are included. The primary surface is 16 (the 3.x twelve plus `add_note`, `job_status`, `cancel_job`, and `find_receipt`). Long calls (`verify_step`, `verify_plan`, `job_status`, `complete_plan` with `verify`) execute on dedicated threads so `cancel_job` and read tools remain responsive. Supported MCP protocols: `2026-07-28` (`server/discover`), `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`.

Pick Trammel's groups for a project in the first `agent-tools` block of the project's root `AGENTS.md` (or `GEMINI.md` fallback when `AGENTS.md` is absent). The server re-reads it on every request and sends `notifications/tools/list_changed` (no restart). `TRAMMEL_TOOLS` / `TRAMMEL_DISABLE` override matching keys:

````markdown
```agent-tools
trammel: disable locks, notes
```
````

| Group | For | Turn it off when |
|---|---|---|
| `core` | `start_plan`, `get_plan`, `resume`, `complete_plan`, `decompose`, `status` | Never (always on). |
| `plan` | Alternative orderings, plan lists, merging, export, estimates, `emit_seam_defect` | You only start, read, and complete plans. |
| `verify` | Clean-copy test runs, receipts, `record_attempt`, `rollback_step` | You run tests yourself every time. |
| `recipes` | Reusing winning strategies for similar goals | One-off work. |
| `constraints` | Persistent rules and failure history | Rules kept elsewhere. |
| `locks` | Multi-agent step claims | Single agent, or CoordinationHub owns leases. |
| `notes` | Handoff notes on a plan | Single session, or Wikifier/CoordinationHub owns notes. |
| `maintenance` | Pruning plans/recipes, usage counts | Almost always; enable for cleanup. |

## Build, lint, test & check commands

```bash
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo run --example check_zero_deps
cargo run --example check_no_todos
cargo run --example check_syntax_core
cargo build --release --locked
cargo run --release --example bench_gate -- --self-test
```

`trammel doctor` outputs JSON by default (`--human` indents); `--version` prints `{"version":"<Cargo.toml version>",...}`. No Python is needed to build, test, or run any check (the migrate tests read the static fixture `tests/fixtures/trammel-3.15.3.db`).

### Adding a language

1. Add comment style in `src/lang/code.rs` if new.
2. Add symbol scanner in `src/lang/symbols.rs` and import resolver in `src/lang/imports.rs`.
3. Register the extension in `src/lang/mod.rs` and language name in `src/lang/analyze.rs`.
4. Add a fixture and check `collect_symbols` + `tests/determinism.rs` before deliberately updating any golden.

## Distribution & safety gotchas

- **Release workflow (`.github/workflows/release.yml`):** Runs only on `v*` tags; verifies version parity across `Cargo.toml`, `npm/*/package.json`, and `server.json`, builds 6 platform binaries (Linux musl, macOS, Windows × x64/arm64) with `SHA256SUMS`, and publishes `@iron_adamant/trammel` via npm trusted publishing (`NPM_PUBLISH=false` skips npm). Never push a tag from a task branch.
- **Mem-Harness compatibility:** Mem-Harness disables `locks, add_constraint, get_constraints, deactivate_constraint` — never rename or remove those tool/group names (`tests/section2_evolution.rs` enforces `ignored_disable == 0`).
- **Tied implicit edges:** Sorted by confidence descending, breaking ties by deterministic sorted-map discovery order.
- **Tool description hygiene:** `tests/` rejects damaged text (`uid=`, `gid=`, unpaired backticks, doubled spaces) across tool descriptions, arg descriptions, and server instructions.
