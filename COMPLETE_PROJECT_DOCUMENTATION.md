# Trammel: project documentation index

**Updated:** 2026-12-25
**Version:** 4.7.0 (Rust binary and npm; Cargo.toml is the source).
**Purpose:** Dependency-aware planning, isolated verification, and recipe memory for coding agents. One std-only crate. Two binaries. 39 MCP tools, 16 primary. Store is `.trammel/`.

## Removed in 4.0.0

The Python package and its tooling left this repository in 4.0.0. Nothing here builds, runs or compares against them (the branch that once held them was deleted in 4.6.1).

| Path | Why it left main |
|------|------------------|
| `trammel/` | Python package. `data/patterns.json` moved to `data/` first, because the Rust binary embeds it. |
| `tests/test_*.py`, `tests/__init__.py` | Python unittest suite. Archetype fixtures and Rust tests stayed. npm checks moved to `tests/npm_packages.rs`. |
| `pyproject.toml` | Python package metadata. User projects may still have their own. The binary reads `[tool.trammel]` from those. |
| `.github/workflows/ci.yml` | Python 3.10-3.13 unittest matrix. |
| `.github/workflows/publish.yml` | PyPI trusted publishing. This tree publishes npm from `release.yml`. |
| `scripts/parity_check.py` | Imported the Python package to compare decompose output. The golden file stayed. |
| `scripts/same_runner_bench.py` | Re-ran the Python package for timings. Only the Rust figures were kept, as `bench/recorded_rust.json`. |
| `docs/wiki/export.py.wiki.md` | Notes for the deleted `trammel/export.py`. Export now lives in `src/export.rs`. |

## Kept on purpose

| Path | Why |
|------|-----|
| `src/`, `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml` | The product. |
| `tests/*.rs`, `tests/archetypes/`, `tests/goldens/` | Rust tests and the decompose golden. |
| `parity/fixtures/`, `parity/goldens/` | Parser tests read these files. |
| `schemas/`, `server.json`, `npm/`, `install.sh`, `install.ps1` | MCP schemas, registry id, npm layout, release installers. |
| `.github/workflows/release.yml` | Six binaries, GitHub Release, npm. `workflow_dispatch` republishes an existing tag. |
| `.github/workflows/rust.yml` | Linux, macOS, and Windows `cargo test`, plus the bench rule. |
| `examples/check_*.rs`, `examples/bench_gate.rs`, `scripts/syntax_core_manifest.txt`, `scripts/release.sh` | CI gates. The checks are std-only Rust ports of the old `scripts/*.py` (same messages and exit codes). |
| `bench/` | Recorded timings. |
| `data/patterns.json` | Compile-time input for implicit edges. |

## Files

| Path | Purpose |
|------|---------|
| `.gitattributes` | LF for source text |
| `.github/workflows/release.yml` | Six release binaries, GitHub Release, npm publish |
| `.github/workflows/rust.yml` | cargo test, zero deps, no markers, syntax core, bench rule |
| `.gitignore` | Build output, store, local databases, editor files |
| `AGENTS.md` | Module map, commands, release rules for agents |
| `CHANGELOG.md` | 4.x releases, newest first, plus the Python 3.15.3 notes |
| `CLAUDE.md` | Source-tree guide for coding agents |
| `Cargo.lock` | Locks the crate to itself. No other packages. |
| `Cargo.toml` | Crate metadata, the version, empty dependencies |
| `GROK_CONNECTORS.md` | How a Grok client starts trammel mcp |
| `LICENSE` | MIT licence |
| `LLM_Development.md` | Chronological log, Python history included |
| `MIGRATION.md` | Differences between the frozen Python 3.15.3 and Rust 4.x, for people moving stores and clients |
| `README.md` | Install, benchmarks, and a link to MIGRATION.md |
| `SYSTEM_PROMPT.md` | MCP and CLI tool loop for LLM clients |
| `bench/rust_measured.json` | Last Rust medians written by `examples/bench_gate.rs` |
| `bench/recorded_rust.json` | Recorded Rust medians (the figures in the README table) |
| `data/patterns.json` | Implicit-edge rules embedded by src/implicit.rs |
| `docs/LLM_CONTRACT.md` | JSON contract 4.0.0 |
| `docs/demo-plan-explore.png` | README screenshot |
| `findings/kimi_review_1/trammel.md_closed` | Historical review note |
| `findings/tmm_kimi_review_3/trammel_closed.md` | Historical review note |
| `install.ps1` | Download a published release on Windows |
| `install.sh` | Download a published release into ~/.local/bin |
| `llms.txt` | Short command card |
| `npm/trammel-darwin-arm64/package.json` | Platform package manifest. The release job copies the binary in. |
| `npm/trammel-darwin-x64/package.json` | Platform package manifest. The release job copies the binary in. |
| `npm/trammel-linux-arm64/package.json` | Platform package manifest. The release job copies the binary in. |
| `npm/trammel-linux-x64/package.json` | Platform package manifest. The release job copies the binary in. |
| `npm/trammel-windows-arm64/package.json` | Platform package manifest. The release job copies the binary in. |
| `npm/trammel-windows-x64/package.json` | Platform package manifest. The release job copies the binary in. |
| `npm/trammel/bin/trammel-mcp.js` | Spawn the platform trammel-mcp binary |
| `npm/trammel/bin/trammel.js` | Spawn the platform trammel binary |
| `npm/trammel/package.json` | Wrapper @iron_adamant/trammel |
| `parity/fixtures/c/broken.c` | Small sample parsed by the Rust language tests |
| `parity/fixtures/c/util.c` | Small sample parsed by the Rust language tests |
| `parity/fixtures/c/util.cc` | Small sample parsed by the Rust language tests |
| `parity/fixtures/c/util.cpp` | Small sample parsed by the Rust language tests |
| `parity/fixtures/c/util.cxx` | Small sample parsed by the Rust language tests |
| `parity/fixtures/c/util.h` | Small sample parsed by the Rust language tests |
| `parity/fixtures/c/util.hpp` | Small sample parsed by the Rust language tests |
| `parity/fixtures/c/util.hxx` | Small sample parsed by the Rust language tests |
| `parity/fixtures/data/broken.json` | Small sample parsed by the Rust language tests |
| `parity/fixtures/data/config.cfg` | Small sample parsed by the Rust language tests |
| `parity/fixtures/data/config.ini` | Small sample parsed by the Rust language tests |
| `parity/fixtures/data/config.json` | Small sample parsed by the Rust language tests |
| `parity/fixtures/data/config.toml` | Small sample parsed by the Rust language tests |
| `parity/fixtures/data/config.yaml` | Small sample parsed by the Rust language tests |
| `parity/fixtures/data/config.yml` | Small sample parsed by the Rust language tests |
| `parity/fixtures/data/query.sql` | Small sample parsed by the Rust language tests |
| `parity/fixtures/go/broken.go` | Small sample parsed by the Rust language tests |
| `parity/fixtures/go/main.go` | Small sample parsed by the Rust language tests |
| `parity/fixtures/javascript/broken.js` | Small sample parsed by the Rust language tests |
| `parity/fixtures/javascript/component.tsx` | Small sample parsed by the Rust language tests |
| `parity/fixtures/javascript/legacy.cjs` | Small sample parsed by the Rust language tests |
| `parity/fixtures/javascript/mod.mjs` | Small sample parsed by the Rust language tests |
| `parity/fixtures/javascript/sample.js` | Small sample parsed by the Rust language tests |
| `parity/fixtures/javascript/types.ts` | Small sample parsed by the Rust language tests |
| `parity/fixtures/javascript/view.jsx` | Small sample parsed by the Rust language tests |
| `parity/fixtures/jvm/App.cs` | Small sample parsed by the Rust language tests |
| `parity/fixtures/jvm/App.java` | Small sample parsed by the Rust language tests |
| `parity/fixtures/jvm/App.kt` | Small sample parsed by the Rust language tests |
| `parity/fixtures/jvm/App.scala` | Small sample parsed by the Rust language tests |
| `parity/fixtures/jvm/broken.java` | Small sample parsed by the Rust language tests |
| `parity/fixtures/jvm/build.kts` | Small sample parsed by the Rust language tests |
| `parity/fixtures/php/app.php` | Small sample parsed by the Rust language tests |
| `parity/fixtures/php/broken.php` | Small sample parsed by the Rust language tests |
| `parity/fixtures/python/broken.py` | Small sample parsed by the Rust language tests |
| `parity/fixtures/python/ext.pyx` | Small sample parsed by the Rust language tests |
| `parity/fixtures/python/sample.py` | Small sample parsed by the Rust language tests |
| `parity/fixtures/python/script.pyw` | Small sample parsed by the Rust language tests |
| `parity/fixtures/python/unicode.py` | Small sample parsed by the Rust language tests |
| `parity/fixtures/ruby/app.rb` | Small sample parsed by the Rust language tests |
| `parity/fixtures/ruby/broken.rb` | Small sample parsed by the Rust language tests |
| `parity/fixtures/rust/broken.rs` | Small sample parsed by the Rust language tests |
| `parity/fixtures/rust/lib.rs` | Small sample parsed by the Rust language tests |
| `parity/fixtures/shell/broken.sh` | Small sample parsed by the Rust language tests |
| `parity/fixtures/shell/run.bash` | Small sample parsed by the Rust language tests |
| `parity/fixtures/shell/run.sh` | Small sample parsed by the Rust language tests |
| `parity/fixtures/shell/run.zsh` | Small sample parsed by the Rust language tests |
| `parity/fixtures/swift/App.swift` | Small sample parsed by the Rust language tests |
| `parity/fixtures/swift/broken.swift` | Small sample parsed by the Rust language tests |
| `parity/fixtures/text/notes.adoc` | Small sample parsed by the Rust language tests |
| `parity/fixtures/text/notes.markdown` | Small sample parsed by the Rust language tests |
| `parity/fixtures/text/notes.rst` | Small sample parsed by the Rust language tests |
| `parity/fixtures/text/notes.txt` | Small sample parsed by the Rust language tests |
| `parity/fixtures/text/rows.csv` | Small sample parsed by the Rust language tests |
| `parity/fixtures/text/rows.tsv` | Small sample parsed by the Rust language tests |
| `parity/fixtures/text/run.log` | Small sample parsed by the Rust language tests |
| `parity/fixtures/text/tiebreak.txt` | Small sample parsed by the Rust language tests |
| `parity/fixtures/web/broken.html` | Small sample parsed by the Rust language tests |
| `parity/fixtures/web/page.htm` | Small sample parsed by the Rust language tests |
| `parity/fixtures/web/site.css` | Small sample parsed by the Rust language tests |
| `parity/fixtures/web/site.less` | Small sample parsed by the Rust language tests |
| `parity/fixtures/web/site.scss` | Small sample parsed by the Rust language tests |
| `parity/goldens/corpora.json` | Historical parser corpus summary |
| `parity/goldens/extensions.json` | Historical extension summary |
| `parity/goldens/fixtures.json` | Parser fixture golden used by Rust tests |
| `rust-toolchain.toml` | Pins rustc 1.99.1 |
| `schemas/add_constraint.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/available_steps.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/claim_step.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/complete_plan.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/deactivate_constraint.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/decompose.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/envelope.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/estimate.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/explore.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/export_plan.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/failure_history.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/get_constraints.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/get_plan.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/get_recipe.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/history.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/list_plans.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/list_recipes.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/list_strategies.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/merge_plans.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/prune_plans.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/prune_recipes.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/record_steps.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/release_step.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/resolve_failure.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/resume.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/save_recipe.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/start_plan.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/status.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/update_plan_status.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/usage_stats.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/validate_recipes.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/verify_plan.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `schemas/verify_step.schema.json` | JSON schema for one MCP tool or the shared envelope |
| `examples/bench_gate.rs` | Time the Rust binary against fixed startup floors |
| `examples/check_no_todos.rs` | Fail on TODO or FIXME in src |
| `examples/check_syntax_core.rs` | Check parser files against the manifest |
| `examples/check_zero_deps.rs` | Fail if Cargo.lock names anything but trammel |
| `examples/support/py.rs` | Line-splitting and number-format helpers the checks share |
| `scripts/release.sh` | Print the tag command after checking Cargo.toml. Does not publish. |
| `scripts/syntax_core_manifest.txt` | SHA-256 of the vendored parser files |
| `server.json` | MCP Registry manifest, schema 2025-12-11, name `io.github.IronAdamant/trammel` |
| `src/benchstat.rs` | Median-interval regression rule |
| `src/bin/trammel_mcp.rs` | trammel-mcp binary |
| `src/canon.rs` | Stable JSON helpers |
| `src/cli.rs` | Argv parser shared by both binaries (including `ready`, `commit-verify`, `--project-root`, `--allow-home-root`) |
| `src/commit_gate.rs` | Idea 1.12 Phase 1 commit verification helpers (staged-set parity, zero-exemption `velum::privacy` secret scan, `git diff --cached --check`, direct `git verify-commit HEAD`, index/message preservation on signing failure) |
| `src/compact_io.rs` | Shared Standalone Conventions: `velum::root` `$HOME`/root refusal and `velum::compact` compact-by-default MCP shaping (`verbose: true`) |
| `src/config.rs` | .trammel.json and [tool.trammel] in a project pyproject.toml |
| `src/contract.rs` | Success and failure envelope |
| `src/doctor.rs` | Local health report, no network |
| `src/export.rs` | trammel.plan JSON |
| `src/git_meta.rs` | Pure-Rust `Sigillum`-compatible `repo_identity` (`git-root:`/`git-unborn:`/`dir:`) and Windows `core.autocrlf` local-first config lookup with UTF-8 BOM, bare boolean, and main-worktree `extensions.worktreeConfig` support (`C2-E2E-1`, `C2-E2E-2`, `MR2-S-15`) |
| `src/gitref.rs` | Trusted OS `git` command wrapper (`--no-optional-locks`, `core.fsmonitor=false`, pure-Rust Windows `core.autocrlf`) and clean commit checkout |
| `src/goal.rs` | Goal text fingerprints and hints |
| `src/harness.rs` | Isolated verify: copy, preflight, test command |
| `src/hash.rs` | SHA-256 (delegated to `src/velum/crypto.rs`) and MD5 |
| `src/host_oracle.rs` | Idea 1.8 Law G7 Schema v2 `host_oracle` ground-truth receipts (`role == "receipt"`, fail-closed host checks) |
| `src/spec_lock.rs` | Idea 1.1 optional Spec-Lock verification gate inside `verify_step`/`verify_fix` (`# repo-id:` validated against `project_root`, trusted `.sig` verify + `sha256-c1` file verification in `ws_tree`) |
| `src/velum/mod.rs` | Subset module root for embedded Velum v0.3.4 core (`compact`, `crypto`, `health`, `json`, `json_parse`, `privacy*`, `root`, `stamp`, `unicode*`) |
| `src/velum/*.rs` | 20 verbatim embedded Velum v0.3.4 core modules pinned by `tests/velum_copy.rs` and verified via `velum embed-check src/velum` |
| `src/implicit.rs` | Naming, shared-state, and co-occurrence edges |
| `src/json.rs` | Std-only JSON parser |
| `src/lang/analyze.rs` | Language detection and project analysis |
| `src/lang/blank.rs` | Blank and comment spans |
| `src/lang/code.rs` | Lossless lexer for non-Python languages |
| `src/lang/imports.rs` | Hand-written import resolvers |
| `src/lang/json.rs` | JSON language helpers |
| `src/lang/kind.rs` | Token kinds |
| `src/lang/mod.rs` | Language module and extension map |
| `src/lang/python/lex.rs` | Python lexer |
| `src/lang/python/mod.rs` | Python parser facade |
| `src/lang/python_symbols/expr.rs` | Python expression walk |
| `src/lang/python_symbols/mod.rs` | Python symbol extraction |
| `src/lang/symbols.rs` | Hand-written symbol scanners |
| `src/lib.rs` | Crate root and version constants |
| `src/attempt_fail.rs` | Failure-capsule attempt persistence and diff metadata |
| `src/attempt_tools.rs` | Handlers for `record_attempt` and `rollback_step` |
| `src/capsule.rs` | `FailureCapsule` validation and 3-question stagnation checks |
| `src/ledger.rs` | 5-state `tool_ledger` (`PASS`/`FAIL`/`NOT_INSTALLED`/`UNSUPPORTED_ENV`/`NOT_RUN`) |
| `src/seam.rs` | Frozen seam contract refs and cross-wave `SEAM_DEFECT_SIGNAL` (`reopen_count <= 1`) |
| `src/snapshot.rs` | Pre-attempt byte snapshots and scope path validation |
| `src/snapshot_git.rs` | Read-only git index inspection and `update-index --index-info` restore |
| `src/snapshot_rollback.rs` | Byte-for-byte rollback execution from saved snapshots |
| `src/testcounts.rs` | Test count parsing across 6 runners (zero-test and `strict_skips` checks) |
| `src/testskip.rs` | Skipped/ignored test name extraction across 6 runners |
| `src/verify_fix.rs` | Two-phase causal fix verification (`PRE_FIX_RED` -> `POST_FIX_GREEN`) |
| `src/verify_fix_checks.rs` | Base build-error detection and phase helpers for `verify_fix` |
| `src/main.rs` | trammel binary |
| `src/mcp.rs` | Stdio MCP server |
| `src/mcp_frame.rs` | Bounded MCP line framing, oversized-line primitive `id` extraction (`C2-CB-1`), and JSON-RPC 2.0 `id` validation (`C2-CB-7`) |
| `src/migrate.rs` | Read-only import of trammel.db |
| `src/planner.rs` | Decompose, explore, plan_and_execute |
| `src/root.rs` | Project root and store path |
| `src/score.rs` | Step relevance |
| `src/similarity.rs` | Recipe text similarity |
| `src/store.rs` | .trammel snapshot, journal, and lock |
| `src/strategies.rs` | Nine beam orderings |
| `src/syntax/STELE_REV` | See the neighbouring files |
| `src/syntax/cst.rs` | Concrete syntax tree |
| `src/syntax/edit.rs` | Syntax edits |
| `src/syntax/incremental.rs` | Incremental reparse |
| `src/syntax/mod.rs` | Syntax core facade |
| `src/syntax/query.rs` | Syntax queries |
| `src/tools.rs` | One dispatch for CLI tools and MCP tools |
| `src/topo.rs` | Topological sort |
| `src/trust_exec.rs` | Trusted OS binary resolution (`sigillum` sibling/`~/.cargo/bin`, OS `ssh-keygen` via `GetSystemDirectoryW`) and detached Spec-Lock `.sig` verification (`C2-E2E-2`) |
| `src/walk.rs` | File walk and ignore rules |
| `tests/archetypes/facade_service/pyproject.toml` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/facade_service/src/coordinator.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/facade_service/src/workers/worker_1.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/facade_service/src/workers/worker_10.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/facade_service/src/workers/worker_11.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/facade_service/src/workers/worker_12.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/facade_service/src/workers/worker_2.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/facade_service/src/workers/worker_3.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/facade_service/src/workers/worker_4.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/facade_service/src/workers/worker_5.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/facade_service/src/workers/worker_6.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/facade_service/src/workers/worker_7.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/facade_service/src/workers/worker_8.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/facade_service/src/workers/worker_9.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/generated_code/pyproject.toml` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/generated_code/src/generated/generated_1.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/generated_code/src/generated/generated_2.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/generated_code/src/generated/generated_3.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/generated_code/src/generated/generated_4.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/generated_code/src/generated/generated_5.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/generated_code/src/handmade/cli.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/generated_code/src/handmade/core.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/pyproject.toml` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/a.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/b.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/c.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/deep/__init__.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/deep/nested/__init__.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/deep/nested/module/__init__.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/deep/nested/module/thing.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/hub.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/m1.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/m2.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/m3.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/m4.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/m5.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/m6.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/m7.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/m8.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/legacy_ball_of_mud/src/shallow.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/monorepo/packages/api/src/api/__init__.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/monorepo/packages/auth/src/auth/__init__.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/monorepo/packages/shared_utils/src/shared_utils/__init__.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/monorepo/packages/shared_utils/src/shared_utils/hashing.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/monorepo/packages/shared_utils/src/shared_utils/tokens.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/monorepo/packages/shared_utils/src/shared_utils/validation.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/monorepo/pyproject.toml` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/pyproject.toml` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/src/module_1.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/src/module_2.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/src/module_3.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/src/module_4.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/src/module_5.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/src/module_6.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/src/module_7.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/src/module_8.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/tests/test_file_1.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/tests/test_file_2.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/tests/test_file_3.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/tests/test_file_4.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/tests/test_file_5.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/archetypes/test_farm/tests/test_file_6.py` | Sample project used by the Rust decompose golden. Not the product. |
| `tests/determinism.rs` | test_farm decompose matches the golden on every OS |
| `tests/four_claims.rs` | Four processes claim one store |
| `tests/goldens/test_farm_decompose.json` | Frozen decompose output, timings removed |
| `tests/npm_packages.rs` | npm names, bins, and release.yml publish order |
| `tests/rollback.rs` | Safe byte-snapshot rollback tests (dirty files, untracked files, staged index, single-use snapshots, no git working-tree writes) |
| `tests/round6_verify.rs` | Skipped test handling, non-runner output, `verify_fix` base build-error rejection, zero-setup linked-worktree verify with `verified_line`, stagnation halt, plain words |
| `tests/section2_evolution.rs` | End-to-end tests for capsules/rollback, seam defects, `verify_fix`, test counts, `tool_ledger`, trajectories, read-side non-creation, git locks, and doc parity |
| `tests/v03_host_oracle.rs` | Integration tests for Idea 1.8 Law G7 host-oracle receipts, Idea 1.1 spec-lock verify, and Idea 1.11 seam handoff coordinates |
| `tests/v03_host_oracle_qa_regressions.rs` | Pass #1 QA regressions (`T3`, `T4`): workspace symlink/junction confinement and live `host_oracle` probe cache bypass |
| `tests/v03_commit_conventions.rs` | Integration tests for Idea 1.12 Phase 1 commit verification, pre-rollback user-hunk safety, and the 4 Shared Standalone Conventions |
| `tests/v03_commit_qa_regressions.rs` | Pass #1 QA regressions (`T1`, `T2`, `T5`–`T9`): `.git`/`.trammel` confinement, `commit_phase1` failure handling, MCP invalid UTF-8 / non-object args, corrupt store protection, and CLI root validation |
| `tests/mr2_regressions.rs` | Meta-Review #2 (`MR2-S-15`) regression tests: UTF-8 BOM, bare boolean `autocrlf`, and main-worktree `extensions.worktreeConfig` `config.worktree` lookup |
| `tests/mr1_regressions.rs` | Meta-Adversarial Review #1 (`MR1-5`, `MR1-8`, `MR1-20`) regression tests: deep JSON depth cap, `trammel-mcp` CLI flags, loopback obfuscations, and `.sigillum` write forbiddance |
| `tests/p2_security_regressions.rs` | Pass #2 QA security & confinement regression tests (`T-P2-1`..`T-P2-3`, `T-P2-7`..`T-P2-11`): workspace junction safety, drive-relative edit refusal, CLI `--export`/MCP `store` confinement, git env stripping, DOS devices, large hook pipe drain, loopback bypasses, and `walk_sources` junctions |
| `tests/p2_runtime_regressions.rs` | Pass #2 QA runtime, encoding, gate & protocol regression tests (`T-P2-4`..`T-P2-6`, `T-P2-12`..`T-P2-15`): RFC 8259 surrogate pairs & emoji round-trip, commit_phase1 skip on failed verify, `verify_fix` host_oracle/spec_lock gates, Go/C/C++/C# UTF-8 char boundaries, schema-corrupt store & corrupt journal refusal, negative limit clamps, `trammel mcp` unknown flags, and MCP non-object JSON `-32600` |
| `tests/c1_regressions.rs` | Combined Suite #1 regression tests (`C1-E2E-3`, `C1-RT-4`): Schema v2 `verify_step`/`verify_fix` host-oracle receipt compatibility (`tool`, `passed`, `schema_version`, `git_tree`, `host_checks`) and case-insensitive `GIT_*` env scrubbing + `-c core.fsmonitor=false` + trusted OS `git.exe` resolution |
| `tests/c2_regressions.rs` | Combined Suite #2 regression tests (`C2-E2E-2`, `C2-CB-1`, `C2-CB-7`, `C2-E2E-1`): scratch-workspace Spec-Lock `# repo-id:` + `.sig` + trusted `sigillum` verification, oversized MCP line `id` extraction and non-primitive `id` `-32600` rejection, and pure-Rust local-first Windows `core.autocrlf` lookup |
| `tests/velum_copy.rs` | Verifies verbatim 20-module Velum v0.3.4 `src/velum/` subset against pinned SHA-256 digests |
| `schemas/record_attempt.schema.json` | Result schema for record_attempt |
| `schemas/rollback_step.schema.json` | Result schema for rollback_step |
| `schemas/emit_seam_defect.schema.json` | Result schema for emit_seam_defect |
| `wiki-local/glossary.md` | Current terms |
| `wiki-local/index.md` | Local wiki hub |
| `wiki-local/spec-project.md` | Short Rust product spec |

## Data flow

1. `trammel` or `trammel-mcp` enters `src/cli.rs` or `src/mcp.rs`.
2. `src/tools.rs` opens `.trammel/` when the tool needs the store, then calls the planner, harness, or store.
3. `src/lang/` and `src/syntax/` read the project. `src/implicit.rs` adds edges from `data/patterns.json`.
4. `src/store.rs` writes `store` and appends `journal`.
5. A `v*` tag runs `release.yml`, which builds the six binaries and publishes `./npm/*`.
