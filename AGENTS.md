# Trammel agent guide

Trammel 4.x is one std-only Rust binary (`trammel`, `trammel-mcp`) and the npm package `@iron_adamant/trammel`. `npx -y @iron_adamant/trammel mcp` starts the MCP server. Older Python releases (3.x and before) are frozen and unsupported and are not part of this repository; nothing here fetches, installs, runs or compares against them. The recorded goldens and the tool's own tests are the reference for behaviour. Do not tag or publish from a task branch.

## Commands

```bash
cargo test
cargo build --release
cargo run --release --example bench_gate -- --self-test
cargo run --example check_zero_deps
cargo run --example check_no_todos
cargo run --example check_syntax_core
```

Those checks are std-only Rust in `examples/`, run from the repo root. No Python is needed to build, test, or check the repo. The migrate tests read `tests/fixtures/trammel-3.15.3.db`, written once by Trammel 3.15.3. `tests/no_legacy.rs` fails if a workflow, test, example, script or installer starts the old Python package or names the branch it lived on.

`trammel doctor` is JSON by default. `--human` prints indented JSON. `--version` prints `{"version":"<Cargo.toml version>",...}`. The version lives only in the manifests (Cargo.toml, Cargo.lock, `npm/*/package.json`, server.json); tests read `CARGO_PKG_VERSION` and fail if a manifest disagrees.

## Module map

- `src/syntax/`, `src/lang/python/`, `src/lang/python_symbols/`, `src/lang/json.rs`, `src/lang/kind.rs`: stele-context parser core, commit `244561a491ac4002b2c4bc94a3884091870a6d11`. `scripts/syntax_core_manifest.txt` is their digest. The only local change is a newline index in `python_symbols` so line numbers stay identical without scanning the file prefix per identifier. `cargo run --example check_syntax_core -- --against DIR` compares with a stele checkout and stops at the first file that differs (one of those two).
- `src/lang/code.rs`: lossless lexer for the other languages.
- `src/lang/symbols.rs`, `src/lang/imports.rs`: hand-written extractors.
- `src/planner.rs`, `src/score.rs`, `src/strategies.rs`, `src/implicit.rs`: decompose and the nine beams. Rules are `data/patterns.json`. Files the goal names (`goal::named_refs`, plus the `files` argument) seed the plan; `src/lang/rust_mods.rs` is the Rust module resolver that finds their neighbours. A named path that does not exist yet is a `create` step (`take_new_files`, ordered by `new_file_edges` and `order_with_new_files`). Step order follows real imports; an inferred edge that would contradict them is dropped (`agreeing`). Python imports (`PyIndex` in `src/lang/imports.rs`) resolve relative imports, `from pkg import module`, names a package `__init__.py` re-exports, the src layout, and a scope that is itself a package.
- `src/harness.rs`, `src/workspace.rs`, `src/jobs.rs`, `src/verify_fix.rs`, `src/ledger.rs`: verify_step and two-phase `verify_fix`. The copy is kept per project at a short path with its own cargo target dir, and reports what a run left behind; background runs are jobs polled with `job_status`. `src/gitref.rs`: the clean checkout behind `ref` (with universal `--no-optional-locks` / `GIT_OPTIONAL_LOCKS=0` and detached-worktree checks). `src/pathlen.rs`: the copy's deepest build path and Windows' limit. `src/testfail.rs`: each failed test's message and denominator-honesty `executed`/`passed`/`skipped` counts across Cargo, pytest, unittest, Go, Jest, and TAP. `src/capsule.rs`: `record_attempt` and safe path-scoped `rollback_step` (`FailureCapsule` `<= 12` lines, 5-way failure taxonomy, Stagnation Circuit Breaker). `src/seam.rs`: frozen seam contract refs and `emit_seam_defect` (`reopen_count <= 1`). A verify with `plan_id` and `step_id` stores its outcome on the step and marks a pass passed (`Store::record_verification`). `src/receipts.rs`: the receipt key (exact tree, command, environment), the evidence pointer and the one-line `summary`; receipts are steps of a standing plan (`Store::add_receipt`), answered again with `stored`, looked up by `find_receipt`. `src/killtree.rs`: each test command runs in its own process group (Windows job object, Unix process group), stopped whole when the run ends, times out or is cancelled. `src/present.rs`: hints and descriptions name tools with `MEM_HARNESS_TOOL_PREFIX` and leave out sentences naming a disabled tool. `src/ready.rs`: `trammel ready [--json]`.
- `src/store.rs`: `.trammel/store` snapshot. `src/migrate.rs` reads an old `trammel.db` and its WAL, read-only.
- `src/mcp.rs`, `src/cli.rs`, `src/tools.rs`: one dispatch for both surfaces. `src/catalogue.rs`: tool descriptions and input schemas for `tools/list`. `src/groups.rs`: tool groups and the `TRAMMEL_TOOLS` / `TRAMMEL_DISABLE` switches.
- `src/benchstat.rs`: the regression rule.

## Add a language

1. Teach `src/lang/code.rs` the comment style if it is new.
2. Add a scanner in `src/lang/symbols.rs` and a resolver in `src/lang/imports.rs`.
3. Register the extension in `src/lang/mod.rs` and the name in `src/lang/analyze.rs`.
4. Add a fixture and compare `collect_symbols` with the golden before changing one.

## MCP

The Rust server advertises **39 tools**. `record_step` and `create_plan` return `tool_removed`. `verify_plan`, `record_attempt`, `rollback_step`, and `emit_seam_defect` are included. The primary surface is 16 (the 3.x twelve plus `add_note`, `job_status`, `cancel_job` and `find_receipt`). Long calls (`verify_step`, `verify_plan`, `job_status`, `complete_plan` with `verify`) run on their own thread, so the server keeps answering; the rest run in order. Protocols: `2026-07-28` (`server/discover`), `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`; `initialize` echoes any of them. New tools need a `schemas/<name>.schema.json` file, a row in `src/tools.rs`, a group in `src/groups.rs`, and a description plus arguments in `src/catalogue.rs` (its tests fail until the arguments match the handler).

## Tied implicit edges

Rust sorts implicit edges by confidence, highest first. Equal confidences keep discovery order from sorted maps. `tests/determinism.rs` checks that `tests/archetypes/test_farm` decomposes to the same bytes on every OS (`tests/goldens/test_farm_decompose.json`, timings removed). A golden changes only with a deliberate, documented change of behaviour.

## Distribution

`.github/workflows/release.yml` runs only on a `v*` tag. It builds six binaries (Linux musl x64 and arm64, macOS x64 and arm64, Windows x64 and arm64), uploads them with `SHA256SUMS` to a GitHub Release, and only then publishes npm. The release job does not check out the repo, so every `gh` command passes `--repo "$GITHUB_REPOSITORY"`. The npm job checks out the repo, authenticates `@iron_adamant` with `NODE_AUTH_TOKEN`, publishes `./npm/<pkg>` (a bare `npm/<pkg>` is a GitHub shorthand), the six platform packages first, then the wrapper, and skips a version that is already on the registry. `workflow_dispatch` with a `tag` input runs only that job and downloads the existing release. The npm job reads the repository secret `NPM_TOKEN` (an npm automation token with publish rights). The workflow does not print the token. Do not create the secret's value in the repo, and do not push a tag from a task branch.

The npm wrapper is `@iron_adamant/trammel` (`npm i -g @iron_adamant/trammel`, `npx @iron_adamant/trammel`). The commands on PATH stay `trammel` and `trammel-mcp`. Its optionalDependencies are `@iron_adamant/trammel-<os>-<arch>` for the six platforms. The release job copies each binary in and publishes with `--access public`. The Rust crate stays at zero dependencies.

## Zero dependencies

`[dependencies]` stays empty. CI fails if `Cargo.lock` names any package other than `trammel`. No build script, no download.

## Benchmarks

A PR is slower only when both are true: the 95% median intervals do not overlap in the slow direction, and the Holm-adjusted one-sided Mann-Whitney p is below 0.05. There is no percentage tolerance. `benchstat` tests cover an A/A run (must pass) and an injected slowdown (must fail). `--version`, `--help` and MCP `initialize` medians must also stay under the fixed startup floors in `examples/bench_gate.rs` (the CI step "Startup stays under the recorded floor"); it starts only the Rust binary.

## Choosing groups

Pick Trammel's groups for a project by adding a line to the project's own AGENTS.md (its root, next to `.git`). The server re-reads it on every request and tells the client the tool list changed, so no restart is needed.

````markdown
```agent-tools
trammel: disable locks, notes
```
````

| Group | For | Turn it off when |
|---|---|---|
| `core` | start_plan, get_plan, resume, complete_plan, decompose, status | Never (always on). |
| `plan` | alternative orderings, plan lists, merging, export, estimates | You only start, read and complete plans. |
| `verify` | running the tests on a copy with your edits, in the background for long builds | You run the tests yourself every time. |
| `recipes` | reusing strategies that worked for similar goals | Work is one-off and nothing repeats. |
| `constraints` | rules and failure history every agent reads | The project keeps its rules elsewhere. |
| `locks` | claims so several agents don't take the same step | One agent works on the project, or CoordinationHub manages leases. |
| `notes` | handoff notes on a plan | One session does the whole job, or handoffs go through another tool (wikifier journal, CoordinationHub messages). |
| `maintenance` | pruning old plans and recipes, usage counts | Almost always; turn it on to clean up a long-lived store. |

Use `trammel: tools <groups>` instead to keep only what you name (plus `core`). Lists take group or tool names, separated by commas or spaces. A wrong name is ignored with a warning in the `initialize` instructions and in `status`; it never stops the server. `TRAMMEL_TOOLS` / `TRAMMEL_DISABLE` in the server's `env` override the matching line.
