# CLAUDE.md

Trammel 4.x is one std-only Rust binary (`trammel`, `trammel-mcp`) plus the npm wrapper `@iron_adamant/trammel`. `npx -y @iron_adamant/trammel mcp` starts the MCP server. Older Python releases (3.x and before) are frozen and unsupported and are not part of this repository; nothing here fetches, installs, runs or compares against them. The recorded goldens (`tests/goldens/`, `tests/fixtures/`, `tests/archetypes/`) and the tool's own tests are the reference for behaviour.

This file is the source-tree guide. Do not confuse it with a client `CLAUDE.md` that tells an assistant how to call the MCP server.

## Commands

```bash
cargo test --locked
cargo build --release
cargo run --example check_zero_deps
cargo run --example check_no_todos
cargo run --example check_syntax_core
cargo run --release --example bench_gate -- --self-test
cargo run --release --example bench_gate -- target/release/trammel
```

The repo checks are std-only Rust in `examples/`. `cargo test` runs their unit tests. Run them from the repo root.

`trammel doctor` is JSON by default. `--human` prints indented JSON. `--version` prints `{"version":"<Cargo.toml version>",...}`. To release X.Y.Z, edit only the manifests: Cargo.toml, Cargo.lock, every `npm/*/package.json` (wrapper `optionalDependencies` too), and server.json. `tests/npm_packages.rs` checks they agree with `CARGO_PKG_VERSION`.

`scripts/release.sh X.Y.Z` checks `Cargo.toml` and prints the tag command. It does not tag or publish.

## Layout

- `src/` is the library. `src/main.rs` and `src/bin/trammel_mcp.rs` are the two binaries. Both call `src/cli.rs` and `src/tools.rs`.
- `src/planner.rs`, `src/score.rs`, `src/strategies.rs`, `src/implicit.rs` decompose a goal and run the nine beams. Implicit-edge rules are `data/patterns.json`, embedded with `include_str!`.
- `src/lang/` detects language, extracts symbols, and resolves imports. Python uses the stele-context parser under `src/syntax/`, `src/lang/python/`, and `src/lang/python_symbols/`. `scripts/syntax_core_manifest.txt` is their digest. Other languages use `src/lang/code.rs`, `src/lang/symbols.rs`, and `src/lang/imports.rs`.
- `src/harness.rs` runs verify_step in the copy kept by `src/workspace.rs` (stable short path per project, `<temp>/trv/<8 hex>/<slot>/t`, files rewritten only when their bytes differ, own `CARGO_TARGET_DIR`, `left_behind` after the run). `src/verify_fix.rs` runs two-phase causal fix verification (`PRE_FIX_RED` on clean `base_ref` -> `POST_FIX_GREEN`). `src/ledger.rs` emits and validates the 5-state `tool_ledger`. `src/capsule.rs` implements `record_attempt`, safe path-scoped `rollback_step`, `<=12`-line `FailureCapsule`, and the 3-question Stagnation Circuit Breaker. `src/seam.rs` handles frozen seam contract refs and `emit_seam_defect` (`reopen_count <= 1`). `src/gitref.rs` stages a clean checkout of a commit for `ref` with `--no-optional-locks` / `GIT_OPTIONAL_LOCKS=0`; `src/pathlen.rs` estimates the deepest build path and applies Windows' 259-character limit; `src/testfail.rs` reads each failed test's message and denominator-honesty counts. `src/jobs.rs` holds verify jobs for `job_status` / `cancel_job`. `src/receipts.rs` keys each run by the exact tree, command and environment; receipts are steps of a standing plan in the store, answered again with `stored` and looked up by `find_receipt`. `src/killtree.rs` runs each test command in its own process group and stops the whole group. `src/present.rs` adjusts hints for the harness prefix and disabled tools. `src/ready.rs` is `trammel ready`.
- `src/store.rs` is the `.trammel/store` snapshot. `src/migrate.rs` reads an old `trammel.db` and its WAL, read-only.
- `schemas/` has one result schema per tool. A new tool needs a schema file, a row in `src/tools.rs`, an entry in `src/catalogue.rs` (description and input schema for `tools/list`), and a group in `src/groups.rs`.
- `tests/archetypes/` and `parity/fixtures/` are sample projects for the Rust tests. They are not a Python package.
- `tests/goldens/test_farm_decompose.json` is the decompose golden. `bench/` holds recorded timings.
- `npm/` is the wrapper and the six platform packages. The release workflow copies binaries in at publish time.

## MCP

The server advertises **39 tools**. Primary surface is 16 (`TRAMMEL_MCP_SURFACE=all` lists the rest). Protocols: `2026-07-28` (`server/discover`), `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`; `initialize` echoes any of them. `record_step` and `create_plan` return `tool_removed`. `verify_plan`, `record_attempt`, `rollback_step`, and `emit_seam_defect` are included. Tool groups (`src/groups.rs`): an `agent-tools` block in the project's AGENTS.md (or GEMINI.md fallback), and `TRAMMEL_TOOLS` / `TRAMMEL_DISABLE` (which win per key), switch groups or tools on and off for MCP; the block is re-read live. A new tool must be added to one group (a test fails otherwise). `tests/goldens/mcp_default_*.jsonl` pin the default `initialize` and `tools/list` (recorded from 4.1.0; changed on purpose in 4.2.0, 4.3.0, 4.4.0, 4.5.0, 4.6.0 and 4.7.0, see the test comment).

## Add a language

1. Teach `src/lang/code.rs` the comment style if it is new.
2. Add a scanner in `src/lang/symbols.rs` and a resolver in `src/lang/imports.rs`.
3. Register the extension in `src/lang/mod.rs` and the name in `src/lang/analyze.rs`.
4. Add a fixture under `parity/fixtures/` and compare `collect_symbols` with the golden before changing one.

## Zero dependencies

`[dependencies]` stays empty. CI fails if `Cargo.lock` names any package other than `trammel`. No build script, no download.

## Release

`.github/workflows/release.yml` runs on a `v*` tag. Its first job fails unless the tag equals the Cargo.toml version and every `npm/*/package.json` and server.json version. It builds six binaries, uploads them with `SHA256SUMS`, then publishes npm. `workflow_dispatch` with a `tag` input republishes an existing release. With the repository variable `NPM_PUBLISH` set to `false`, a tag push skips npm (the GitHub Release still happens); a later `workflow_dispatch` publishes it. Do not push a tag from a task branch. Do not create `NPM_TOKEN` in the repo.

## Benchmarks

A PR is slower only when both are true: the 95% median intervals do not overlap in the slow direction, and the Holm-adjusted one-sided Mann-Whitney p is below 0.05. There is no percentage tolerance. `benchstat` tests cover an A/A run (must pass) and an injected slowdown (must fail). `--version`, `--help` and MCP `initialize` medians must also stay under the fixed startup floors in `examples/bench_gate.rs` (the CI step "Startup stays under the recorded floor"); it starts only the Rust binary.

## Docs

`AGENTS.md` is the short module map. `SYSTEM_PROMPT.md` is the tool loop for MCP clients. `docs/LLM_CONTRACT.md` is the JSON contract. `README.md` is the install and benchmark page.
