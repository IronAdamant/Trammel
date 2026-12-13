# Trammel

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![npm](https://img.shields.io/npm/v/%40iron_adamant%2Ftrammel)](https://www.npmjs.com/package/@iron_adamant/trammel)

**Trammel helps coding agents plan, verify, and hand off multi-file changes.**

Give it a goal and a project. It reads the imports and symbols, orders the files to change by dependency, checks edits by running the tests on a temporary copy of the project, and keeps plans, rules, failures, and successful strategies in `.trammel/` so the next session or another agent can pick the work up. It is one std-only Rust binary (`trammel`, `trammel-mcp`) with no dependencies and no network access.

> Trammel is a tool for LLMs, not a tool that calls LLMs. It does not write code; the agent does.

![Trammel Plan & Explore Demo](docs/demo-plan-explore.png)

**15 languages:** Python, TypeScript, JavaScript, Go, Rust, C/C++, Java/Kotlin, C#, Ruby, PHP, Swift, Dart, Zig.

## What an agent gets

| Call | What it saves the agent |
|---|---|
| `start_plan` / `decompose` | One call returns the files a goal touches, code in dependency order and then tests, each with a role and goal relevance. Name the files in the goal (or pass `files`) and the plan starts from them plus a few direct neighbours. Worth it for multi-file changes and handoffs; for a one-file edit, just edit. |
| `verify_step` | "Does this commit pass?" before a push, a merge or a hand-back, with no plan needed: `ref: "HEAD"` runs the tests on a clean checkout of the commit (tracked files, line endings as a fresh checkout makes them), and no `ref` tests the working tree as it is, both in a copy, never in your tree. `verify_fix: true` runs two-phase causal proof (`PRE_FIX_RED` on clean `base_ref`, then `POST_FIX_GREEN` on the patched tree, rejecting tautological passes as `NON_CAUSAL_TEST_FAIL`); `preflight_uncommitted: true` refuses detached-HEAD worktrees. Every run emits a uniform 5-state `tool_ledger` (`PASS\|FAIL\|NOT_INSTALLED\|UNSUPPORTED_ENV\|NOT_RUN`), parses `test_counts` (`executed`/`passed`/`skipped`, failing closed on 0 executed tests or unexpected skips), and keeps a receipt keyed by the exact tree, the command and the environment, carrying `evidence` for Adsertio. The same question asked again is answered from the receipt at once (`stored`, with when it ran); `rerun: true` runs it again. The reply says `PASS` or `FAIL` in `summary`, each failed test with its message, where the copy is and how deep its build paths go, and what the run left behind. The copy and its cargo target dir are kept, so a second run rebuilds only what changed. `edits` checks files before you write them; `plan_id` and `step_id` also store the outcome on a plan step. A call blocks until the run ends (`timeout_s`, default 300, at most six hours); `waitSeconds` returns a `job_id` early for `job_status`. The test command and everything it starts are stopped together when the run ends, times out or is cancelled. |
| `record_attempt` / `rollback_step` | Snapshot tracked vs. newly created files strictly inside a step's declared `files`, store a validated `<=12`-line `FailureCapsule` (`failure_class`, `next_role`, `brief_attribution_checked: true`), evaluate the 3-question Stagnation Circuit Breaker after Gen 2 failure (`HALT_ESCALATE`), and safely restore only scoped tracked files (`git restore --source=HEAD --staged --worktree`) and remove only worker-created untracked files (never `git reset --hard`). |
| `emit_seam_defect` | Emit a cross-wave `SEAM_DEFECT_SIGNAL` against frozen seam contracts attached on `start_plan`, reopening affected upstream steps once (`reopen_count <= 1`) and halting with `HALT_ESCALATE` on a second signal for the same `seam_id`. |
| `find_receipt` | "Did suite X pass on commit Y?" for a reviewer, without running anything: the receipts for a commit (or the working tree) and a command, each with passed or failed, when it ran, and its evidence pointer. |
| `decompose` read cost | Each step says how much it makes an agent read (`read.tokens`, from the files on disk), so a lead can slice a builder's work to fit its context. |
| `get_plan` / `resume` / `add_note` | A saved plan with step status, claims, each step's last verify outcome, and the previous agent's notes: how a new session or a sub-agent picks up work cold. `resume` also names the first step without a passing verify. |
| `add_constraint` / `get_constraints` | Rules and known-bad approaches that every later agent reads before editing. |
| `claim_step` / `available_steps` / `record_steps` | Several agents on one plan without doing the same step twice. Claims expire after 10 minutes. |
| `complete_plan` / `get_recipe` | A strategy that worked, matched to later goals by text similarity. `complete_plan` with `verify: true` and `note` tests, leaves the handoff note and closes the plan in one call. |

## Install

```bash
npm i -g @iron_adamant/trammel        # puts trammel and trammel-mcp on PATH
npx -y @iron_adamant/trammel mcp      # or run the MCP server without installing
```

Without npm, from a GitHub Release: `sh install.sh` (Linux or macOS, into `~/.local/bin`) or `install.ps1` (Windows, into `%LOCALAPPDATA%\trammel\bin`). From this checkout: `cargo build --release`, which builds `target/release/trammel` and `target/release/trammel-mcp`.

## Use it from an MCP client

Claude Code:

```bash
claude mcp add trammel -- npx -y @iron_adamant/trammel mcp
```

Any client with a JSON config (Cursor, Claude Desktop, and others):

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

The server speaks stdio (protocols `2026-07-28`, `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`) and works on the project in its working directory; every tool also takes `project_root`. `tools/list` shows 16 primary tools with full input schemas. Set `TRAMMEL_MCP_SURFACE=all` in the server's environment to list all 39, including the multi-agent, rollback, failure-capsule, and seam-defect tools.

### Tool groups

Every tool is in one group. Agents choose a project's groups in its AGENTS.md (see Choosing groups below); an operator can override with two variables in the server's `env`. Either way, an agent running several suite tools keeps only the parts it uses. They shape the MCP listing only; the CLI is unchanged.

| Group | Tools | Overlaps with |
|---|---|---|
| `core` (always on) | `start_plan`, `decompose`, `get_plan`, `resume`, `complete_plan`, `status` | |
| `plan` | `explore`, `list_plans`, `update_plan_status`, `merge_plans`, `export_plan`, `record_steps`, `history`, `estimate`, `list_strategies`, `emit_seam_defect` | |
| `verify` | `verify_step`, `verify_plan`, `job_status`, `cancel_job`, `find_receipt`, `record_attempt`, `rollback_step` | Chisel `start_job` / `job_status` |
| `recipes` | `save_recipe`, `get_recipe`, `list_recipes` | |
| `constraints` | `add_constraint`, `get_constraints`, `deactivate_constraint`, `resolve_failure`, `failure_history` | |
| `locks` | `claim_step`, `release_step`, `available_steps` | Chisel locks, CoordinationHub leases |
| `notes` | `add_note` | wikifier journal notes |
| `maintenance` | `prune_recipes`, `prune_plans`, `validate_recipes`, `usage_stats` | |

- `TRAMMEL_TOOLS`: comma-separated groups and/or tool names to expose (plus `core`); `all` means everything. When set, it replaces the `TRAMMEL_MCP_SURFACE` default listing.
- `TRAMMEL_DISABLE`: comma-separated groups and/or tool names to hide, applied after `TRAMMEL_TOOLS`. `core` cannot be disabled.
- Case and spaces are ignored. An unknown name (or `core` in `TRAMMEL_DISABLE`) stops the server at startup with one line on stderr and exit code 2, so the client shows it as failed. A call to a hidden tool returns an error that says which variable or AGENTS.md line to change.
- Precedence, per key: `TRAMMEL_TOOLS` over the AGENTS.md `tools` line, `TRAMMEL_DISABLE` over the `disable` line, then the built-in default.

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
| `verify` | running the tests on a copy with your edits | You run the tests yourself every time. |
| `recipes` | reusing strategies that worked for similar goals | Work is one-off and nothing repeats. |
| `constraints` | rules and failure history every agent reads | The project keeps its rules elsewhere. |
| `locks` | claims so several agents don't take the same step | One agent works on the project, or CoordinationHub manages leases. |
| `notes` | handoff notes on a plan | One session does the whole job, or handoffs go through another tool (wikifier journal, CoordinationHub messages). |
| `maintenance` | pruning old plans and recipes, usage counts | Almost always; turn it on to clean up a long-lived store. |

Use `trammel: tools <groups>` instead to keep only what you name (plus `core`). Lists take group or tool names, separated by commas or spaces. A wrong name is ignored with a warning in the `initialize` instructions and in `status`; it never stops the server. `TRAMMEL_TOOLS` / `TRAMMEL_DISABLE` in the server's `env` override the matching line.

`tools/list` sizes: default 17,554 bytes; with `TRAMMEL_MCP_SURFACE=all` 31,405, minus `locks` 29,343, minus `notes` 30,502, minus both 28,440; `TRAMMEL_TOOLS=core` 8,114; behind Mem-Harness with its usual switches 16,503.

A typical loop:

1. `get_constraints` and `get_recipe` for anything learned earlier.
2. `start_plan` with the goal. Keep the `plan_id`; each step in the reply has its `id`. Files the goal names that do not exist yet are `create` steps.
3. For each step: edit, then `verify_step` with the changed files and the step's `plan_id` and `step_id`, so the outcome is stored on the step and a pass marks it `passed`. Fix and repeat until it passes. Read `left_behind` and `failed_tests` in the reply. If the same command already ran on this exact tree, the reply is that run's outcome with `stored` (`rerun: true` runs the tests anyway).
4. Before you push, `verify_step` with `ref: "HEAD"` runs the tests on a clean checkout of the commit, as CI will see it, and keeps the receipt. A reviewer checks it with `find_receipt`.
5. `complete_plan` with `verify: true` and `note` runs the tests, adds the handoff note and closes the plan in one call (a failure leaves it open). It saves the strategy as a recipe.

For a three-step plan that is 1 + 3 + 1 = 5 calls: `start_plan`, one `verify_step` per step, `complete_plan`. Before this release the same loop took 8: `get_plan` for the step ids, and `verify_step`, `add_note` and `complete_plan` at the end.

To hand off, `add_note` what you did and what is left, and give the next agent the `plan_id`; it calls `resume`, reads the notes, and starts at `next_step`, the first step without a passing verify. [SYSTEM_PROMPT.md](SYSTEM_PROMPT.md) is a fuller prompt for MCP clients. [docs/LLM_CONTRACT.md](docs/LLM_CONTRACT.md) is the JSON contract.

## Use it from the command line

Every tool is also a subcommand. Output is one JSON object on stdout; `--human` indents it.

```bash
trammel doctor                                   # store path, languages, next steps
trammel ready --json                             # one line: ready, state, summary, fix
trammel verify_step --ref HEAD --test_cmd "cargo test"   # does HEAD pass? keeps a receipt
trammel find_receipt --ref HEAD                  # did it pass? nothing runs
trammel decompose --goal "add retries to the HTTP client" --project-root .
trammel start_plan --goal "add retries to the HTTP client" --summary_only true
trammel get_plan --plan_id 1
trammel "refactor auth module" --dry-run         # plan only, nine orderings
trammel "fix tests" --test-cmd pytest -x -q      # plan, then run the tests per ordering
```

`trammel ready` answers in well under a second, from the store file alone: `ready` is true whenever the store can be read (Trammel builds no index; `state` is `missing` before the first plan or verify creates the store), false with a `fix` for a store that does not parse (`damaged`) or an old `trammel.db` that needs `trammel migrate` (`stale`). Without `--json` it prints the summary and the fix.

`trammel migrate` imports an old Python `trammel.db` into `.trammel/` and leaves the SQLite file in place.

## How it works

1. **Decompose.** Parse the project's imports and symbols, add edges inferred from naming and shared-state rules (`data/patterns.json`), sort files by dependency, and score each file's relevance to the goal. When the goal names files (paths, `game.rs`, `` `timeline` ``, `app::sight`) or `files` is passed, the plan is those files plus their direct dependencies, dependents and tests from real imports, capped and ranked below them. Otherwise a whole-repo plan keeps the 15 most relevant files unless `expand_repo` is false. Code comes before tests.
2. **Explore.** Nine orderings (bottom-up, top-down, risk-first, and others) of the same steps, for when the default order is not the one you want.
3. **Verify.** Bring a copy of the project (in a git repo, the files git would commit; ignored build output and data stay behind) up to date, rewriting only files that differ, apply the edits, check syntax, run the test command with the copy's own `CARGO_TARGET_DIR`, and report pass or fail with capped output, `elapsed_s`, and `timed_out` when the limit was hit. With `ref`, the copy is a clean checkout of that commit instead: git reads the commit into a temporary index and `checkout-index` writes it with `.gitattributes` and this repository's line-ending settings, so the project's index, HEAD and worktree list are not touched. The copy lives at `<temp>/trv/<8 hex>/<slot>/t`, its build output at `.../<slot>/b` (`TRAMMEL_VERIFY_CACHE=<dir>` moves it, `0` makes a fresh copy each time). `copy.longest_path` estimates the longest path a build creates there: the deepest copied file, or for a cargo project the target dir plus cargo's incremental files for the longest crate name (about 118 characters plus the name). On Windows the reply warns from 240 characters and refuses past 259 with `path_too_long`. After the run `left_behind` lists what the run created, changed or deleted in the copy (build output under `target`, `node_modules` and other generated folders does not count), and marks a change of line endings only; the next run restores the copy. A failed run lists `failed_tests` with each test's message (cargo, unittest, pytest, go test, Jest), up to 8 tests of 400 characters each.
4. **Constrain.** Store rules and failures so later agents see them.
5. **Remember.** Save a successful strategy; `get_recipe` matches later goals by a text blend (trigram cosine, word Jaccard, substring).

State lives in `.trammel/` in the project. Several processes can share it; writes take a file lock.

## Configuration

Optional. `.trammel.json` in the project root (or `[tool.trammel]` in `pyproject.toml`):

```json
{
  "default_scope": "src/",
  "focus_keywords": ["auth", "login"],
  "max_files": 50,
  "test_cmd": ["cargo", "test"],
  "verify_timeout_s": 600
}
```

`verify_step` takes its test command from the call's `test_cmd`, then this file, then the language default (`python -m unittest`, `cargo test`, `npm test`, `go test ./...`, and so on), and its time limit from `timeout_s`, then `verify_timeout_s`, then 300 seconds. A run may take up to six hours (21600 seconds); the call blocks until it ends, or returns a `job_id` early with `waitSeconds`. `TRAMMEL_TELEMETRY=1` records local usage counts; nothing leaves the machine.

## Benchmarks

Figures below were measured, not estimated. They are recorded in `bench/recorded_rust.json`: Linux 6.12.94 x86_64, 4 vCPU Intel Xeon, 15.6 GB, rustc 1.99.1, 2026-11-03. rich is the 13.9.4 git tag (190 `.py` files) and flask the 3.1.0 sdist (83 `.py` files), used only as sample projects to analyse. Startup and cold MCP rows are 10 runs, the flask full run is 3, every other row is 7. Values are medians in milliseconds.

| Benchmark | Rust median (ms) |
|---|---:|
| CLI `--version` | 0.70 |
| CLI `--help` | 0.71 |
| CLI dry-run rich | 19.89 |
| CLI dry-run flask | 10.41 |
| CLI dry-run trammel-src | 11.87 |
| CLI full flask, test command `true` | 28.44 |
| MCP primary `initialize` | 0.94 |
| MCP primary `tools/list` | 0.10 |
| MCP all `initialize` | 0.94 |
| MCP all `tools/list` | 0.32 |
| MCP status, empty store | 0.16 |
| MCP estimate rich | 1.01 |
| MCP decompose rich | 20.85 |
| MCP decompose rich, summary only | 19.76 |
| MCP decompose flask | 8.81 |
| MCP explore rich, 3 beams | 20.29 |
| MCP start_plan rich | 20.60 |
| MCP get_plan | 0.54 |
| MCP resume | 0.49 |
| MCP verify_step, rich import | 135.34 |
| MCP verify_step, Trammel unit tests | 2767.64 |
| MCP record_steps | 1.65 |
| MCP add_constraint | 0.94 |
| MCP get_constraints | 0.24 |
| MCP export_plan | 0.58 |
| MCP complete_plan | 1.14 |
| MCP get_recipe | 0.53 |
| MCP list_plans | 0.34 |
| MCP status after the flow | 0.26 |
| MCP VmHWM after the flow (MB) | 8.09 |

`tools/list` payload, one measurement of the JSON line when these were recorded: primary 3,340 bytes and 12 tools, all 8,777 bytes and 32 tools. This x86_64 release build is `trammel` 2,131,840 bytes and `trammel-mcp` 2,032,264 bytes. Since those runs, `tools/list` carries full input schemas, so its payload is larger; [MIGRATION.md](MIGRATION.md) has the current sizes.

Two checks keep a release from getting slower. The startup floor in `examples/bench_gate.rs` fails a build whose `--version`, `--help` or MCP `initialize` median is at or above a fixed floor (20, 20 and 25 ms; the recorded medians are under 1 ms). It starts nothing but the Rust binary. The regression rule (an A/A run passes, an injected slowdown fails, no percentage tolerance) is `cargo test --lib benchstat`.

## Coming from the Python version

Trammel 3.15.3 was the last Python release. Python releases still on PyPI are frozen, unsupported and not part of this repository; their release notes are in [docs/PYTHON_CHANGELOG.md](docs/PYTHON_CHANGELOG.md). The commands, the 12 primary tool names of 3.x (4.x adds `add_note`), the nine beam names, the 15 languages, `.trammel.json`, `trammel.plan` exports, and the 10 minute claim are unchanged. `trammel migrate` imports an old store. [MIGRATION.md](MIGRATION.md) lists every difference, each marked as an intentional change, a bug fixed from Python, or not supported.

## Development

```bash
cargo test --locked                       # library, CLI, MCP, and repo-check tests
cargo run --example check_zero_deps       # Cargo.lock names only trammel
cargo run --example check_no_todos        # no TODO or FIXME left in src/
cargo run --example check_syntax_core     # vendored parser files match the manifest
cargo build --release
cargo run --release --example bench_gate -- target/release/trammel
```

CI runs these on Linux, macOS, and Windows. The crate has no dependencies and `[dependencies]` stays empty; the repo checks are std-only Rust too. [AGENTS.md](AGENTS.md) maps the modules and explains how to add a language or a tool.

| Path | Contents |
|---|---|
| `src/` | Library and the `trammel` / `trammel-mcp` binaries |
| `examples/` | Repo checks and the benchmark gate |
| `schemas/` | Result schema per MCP tool |
| `data/patterns.json` | Implicit-edge rules, embedded at compile time |
| `tests/`, `parity/fixtures/` | Rust tests, sample projects, decompose golden |
| `npm/` | The npm wrapper and six platform packages |
| `bench/` | Recorded Rust timings |

Releases: a `v*` tag runs `.github/workflows/release.yml`, which checks that the tag matches the version in Cargo.toml, the npm packages and server.json, builds six binaries (Linux musl, macOS, and Windows, each x64 and arm64), uploads them with `SHA256SUMS`, and publishes the npm packages. `scripts/release.sh` checks the version and prints the tag command; it does not publish. To cut a tag and a GitHub Release without publishing to npm, set the repository variable `NPM_PUBLISH` to `false` before tagging, then run the Release workflow by hand with that tag later (and remove the variable). `server.json` is the MCP Registry manifest for `io.github.IronAdamant/trammel`. Changes are in [CHANGELOG.md](CHANGELOG.md).

Trammel works on its own. With [Stele](https://github.com/IronAdamant/stele-context) and [Chisel](https://github.com/IronAdamant/Chisel) the three meet at the MCP layer, with no code dependency between them.

## License

MIT. See [LICENSE](LICENSE).
