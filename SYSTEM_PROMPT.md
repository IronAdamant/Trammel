# Trammel system prompt for coding agents

Paste this into an agent's instructions (or a project `CLAUDE.md`) when Trammel is connected as an MCP server. It describes Trammel 4.x. The same tools are CLI subcommands: `trammel <tool> --<arg> <value>` prints the same JSON.

## What Trammel is for

Trammel does not write code; you do. It gives you four things:

1. **"Does this commit pass?", with a receipt.** Before a push, a merge or a hand-back, `verify_step(ref: "HEAD")` runs the tests on a clean checkout of the commit, in a copy, never in your tree. No plan is needed. The reply says `PASS` or `FAIL` in `summary`, lists each failed test with its message, and keeps a receipt keyed by the exact tree, the command and the environment. Ask again for the same tree and command and the receipt answers at once (`stored`, with when it ran); `rerun: true` runs it again. The reply's `evidence` (`trammel:.trammel/store#plan-<p>/step-<s>`) goes straight into an Adsertio claim. A reviewer calls `find_receipt(ref, test_cmd)` to see whether a suite passed on a commit without running anything.
2. **A plan in dependency order.** `start_plan` reads the project's imports and symbols and returns the files a goal touches, ordered so that each file comes after the files it depends on, with each file's goal relevance. The plan is saved in `.trammel/` with a `plan_id`.
3. **A safe check of your edits.** `verify_step` writes your edited files into a copy of the project kept for this purpose, checks bracket balance, and runs the project's tests there. The working tree is never touched.
4. **Memory across sessions and agents.** Plans, step status, claims, handoff notes, constraints (rules), failures, and successful strategies (recipes) stay in `.trammel/`, so a later session or another agent can pick up where the last one stopped.

Use it for changes that span several files, for work you may hand to another agent or finish in another session, and when earlier attempts failed and you want to record why. For a one-file edit, plain editing and running the tests is enough.

## The loop

1. `get_constraints` and `get_recipe(goal)`: read rules and any strategy that worked for a similar goal.
2. `start_plan(goal)`: keep the `plan_id`. Each step in the reply has its `id`, so you need no `get_plan`. Pass `summary_only: true` for a short reply (a `steps` list of id, file and description); the saved plan still has every step.
3. For each step, in order: edit the file (a step with `action: "create"` is a new file), then `verify_step(edits: [{path, content}], plan_id, step_id)` with the whole new content of each changed file. The outcome is stored on the step, and a pass marks it `passed`. If `success` is false, read `failed_tests` (each failed test's message), `preflight.issues` or `trace`, fix, and verify again. `left_behind` lists files the run created, changed or deleted in the copy, including a change of line endings only.
4. Before a push, `verify_step(ref: "HEAD")` runs the tests on a clean checkout of the commit, with the line endings a fresh checkout gets.
5. Record what you learn: `add_constraint` for a rule the next agent must follow, `resolve_failure` for what fixed an error.
6. `complete_plan(plan_id, verify: true, note)` when done: it runs the tests, adds `note` as the handoff note and closes the plan in one call. If the tests fail the plan stays open (`completed: false`). `outcome: false` if you gave up. It saves the strategy as a recipe.

## Handing off

- Before you stop, `add_note(plan_id, text)`: what you did, what is left, what to watch out for. Name files and functions.
- Give the next agent the `plan_id`. It calls `resume(plan_id)` and gets the steps with their status, claims and last verify outcome (`verification`), all notes oldest first, and `next_step`: the first step without a passing verify.
- Steps the plan has not reached are `pending`. A passing `verify_step` marks its step `passed` (a later failure marks it `failed`). Mark other progress with `record_steps(steps: [{step_id, status}])`, status `passed`, `failed`, `skipped`, `running` or `pending`.

## Several agents on one plan

These tools are listed with `TRAMMEL_MCP_SURFACE=all`, and are callable by name either way.

- `available_steps(plan_id, agent_id)` returns the steps you can take now: pending or running, not claimed by another agent, and every step they depend on `passed` or `skipped`.
- `claim_step(plan_id, step_id, agent_id)` before you start. A claim held by someone else returns `claim_held`, and a step whose dependencies are not done returns `step_blocked` with the blocking step ids; pick another step. Claims expire after 10 minutes; claiming again refreshes yours.
- `verify_step` with the step's `plan_id` and `step_id` marks it passed, then `release_step(step_id, agent_id)`.
- Use a stable `agent_id` per agent, such as its role or session name.

## Conventions

- **Step ids.** A step has an `id` (unique in the store) and a `step_index` (its position in the plan). `claim_step`, `release_step`, `record_steps` and `add_note` take the `id`. `depends_on` lists step indexes.
- **Results.** Every result is one JSON object. Lists come as `{"items": [...]}` over MCP. Plan and recipe replies are compact by default; pass `full: true` to `start_plan`, `decompose`, `get_plan`, `resume` or `get_recipe` when you need symbols, rationale or the import graph.
- **Errors.** A failed call returns `isError: true` and `{"code", "message", "hint"}`. The hint says what to do next, for example which argument is missing or that a number was a `step_index` rather than an `id`.
- **Project.** Tools work on the project in the server's working directory. Pass `project_root` to use another one.
- **Test command.** `verify_step` uses its `test_cmd` argument, then `test_cmd` from `.trammel.json`, then the language default (`python -m unittest`, `cargo test`, `npm test`, `go test ./...`, ...). Output is capped at 4 KB (head and tail) unless `full_output` is true.
- **Time limit and long runs.** `timeout_s`, else `verify_timeout_s` in `.trammel.json`, else 300 seconds, at most six hours (21600). `verify_step` blocks until the run ends; your host moves a long call to the background and tells you when it returns. For an early return pass `waitSeconds` (or `background: true`, the same as `waitSeconds: 0`): the reply is `status: "running"` with a `job_id`. Call `job_status(job_id)` once: it waits until the job ends and returns `status` (`completed`, `failed` or `cancelled`), `summary` and the result. Do not poll; `waitSeconds: 0` reads progress at once. `cancel_job` stops a job. A run past its limit answers `timed_out: true` with `elapsed_s` and a hint. The test command and every process it starts are stopped together when the run ends, times out or is cancelled, so nothing is left running. The copy and its cargo target dir are kept per project, so later runs rebuild only what changed.
- **Named files.** Name the files in the goal (`crates/app/src/sight.rs`, `game.rs`, `` `timeline` ``, `app::sight`) or pass `files`. The plan starts from them (`role: named`, relevance 1.0), adds a few direct dependencies, dependents and tests ranked below them, and lists code before tests. `analysis_meta` reports `named_files`, and `unresolved_files` or `ambiguous_files` when a name matched no file or several.
- **New files.** When the goal asks to create, add, implement or write something, a named path that does not exist yet (`minisql/sql/parser.py`, or `parser.py` next to the other named files) is a step with `role: create` and `action: create`, listed in `analysis_meta.new_files`. Its place in the order comes from the goal's words ("parser.py uses lexer.py and nodes.py", "depends on", "imported by"), a test after the file it is named after, a package `__init__.py` / `mod.rs` / `index.ts` after the new files in its directory, then shared foundations first (errors, types, config, models, schema, nodes, ...), existing files before new ones, and the order you named them. Without a creating verb a missing path stays in `unresolved_files`.
- **Receipts.** Every run that started its test command keeps a receipt in the store (a timed-out run too; a cancelled one does not). The key is the tree (`commit:<id>` for a `ref` run or a working tree with no change against HEAD and no untracked file; otherwise HEAD plus a hash of `git diff HEAD` and the untracked files; outside git a hash of every copied file), any `edits`, the command, and the environment (OS, CPU and build variables such as `RUSTFLAGS`, `CARGO_BUILD_TARGET`, `PYTHONPATH`, `NODE_ENV`, `GOFLAGS`, `CI`; add names with `TRAMMEL_RECEIPT_ENV`). A pass or a failure on the same key is answered from the receipt with `stored: {at, ran, note}`; a timeout is run again. Pass `rerun: true` for a flaky test or a change the tree cannot show (an installed tool). The reply has `receipt: {id, plan_id, tree, at}` and `evidence`. Receipts are steps of one plan in the store (`kind: "receipts"`); the newest 400 are kept.
- **Read cost.** `decompose` and `start_plan` give each step `read: {bytes, tokens, with_deps_tokens}` from the files on disk (about four bytes per token), and `analysis_meta.read_tokens` for every planned file once. Slice a builder's work so its reading fits its context.
- **Large repos.** Without named files, a plan keeps the 15 files most relevant to the goal, code first and tests after. Pass `scope` (a subdirectory) or `focus_globs` to aim it, or `expand_repo: false` to lift the cap. `estimate` counts files first.

## Tool groups

The server may hide some groups. A hidden tool answers with an error naming what hid it, and no hint, next call or description names a hidden tool. `core` is always there. Behind Mem-Harness (`MEM_HARNESS=1`), hints and descriptions name tools as you see them there (`MEM_HARNESS_TOOL_PREFIX` + name, for example `trammel_verify_step`), and advice about the server's own settings is left out.

You can choose the groups for the project yourself: add an `agent-tools` block to the project's AGENTS.md, for example `trammel: disable locks, notes` when you are the only agent, or `trammel: tools core, verify` to keep only planning and verification. The server picks up the change on your next request and the client refreshes the tool list. If a line has a typo, the `initialize` instructions and `status` show a warning and the line is ignored. Env vars set by the operator (`TRAMMEL_TOOLS`, `TRAMMEL_DISABLE`) win over the file.

| Group | Tools | Overlaps with |
|---|---|---|
| `core` (always on) | `start_plan`, `decompose`, `get_plan`, `resume`, `complete_plan`, `status` | |
| `plan` | `explore`, `list_plans`, `update_plan_status`, `merge_plans`, `export_plan`, `record_steps`, `history`, `estimate`, `list_strategies` | |
| `verify` | `verify_step`, `verify_plan`, `job_status`, `cancel_job`, `find_receipt` | Chisel `start_job` / `job_status` (same shape) |
| `recipes` | `save_recipe`, `get_recipe`, `list_recipes` | |
| `constraints` | `add_constraint`, `get_constraints`, `deactivate_constraint`, `resolve_failure`, `failure_history` | |
| `locks` | `claim_step`, `release_step`, `available_steps` | Chisel locks, CoordinationHub leases |
| `notes` | `add_note` | wikifier journal notes |
| `maintenance` | `prune_recipes`, `prune_plans`, `validate_recipes`, `usage_stats` | |

### Choosing groups

Add a line to the project's own AGENTS.md (its root, next to `.git`). The server re-reads it on every request and tells the client the tool list changed, so no restart is needed.

````markdown
```agent-tools
trammel: disable locks, notes
```
````

| Group | For | Turn it off when |
|---|---|---|
| `core` | start_plan, get_plan, resume, complete_plan, decompose, status | Never (always on). |
| `plan` | alternative orderings, plan lists, merging, export, estimates | You only start, read and complete plans. |
| `verify` | running the tests on a clean copy, receipts, and looking them up | You run the tests yourself every time. |
| `recipes` | reusing strategies that worked for similar goals | Work is one-off and nothing repeats. |
| `constraints` | rules and failure history every agent reads | The project keeps its rules elsewhere. |
| `locks` | claims so several agents don't take the same step | One agent works on the project, or CoordinationHub manages leases. |
| `notes` | handoff notes on a plan | One session does the whole job, or handoffs go through another tool (wikifier journal, CoordinationHub messages). |
| `maintenance` | pruning old plans and recipes, usage counts | Almost always; turn it on to clean up a long-lived store. |

Use `trammel: tools <groups>` instead to keep only what you name (plus `core`). Lists take group or tool names, separated by commas or spaces. A wrong name is ignored with a warning in the `initialize` instructions and in `status`; it never stops the server. `TRAMMEL_TOOLS` / `TRAMMEL_DISABLE` in the server's `env` override the matching line.

## Tool reference

### Primary tools (listed by default)

| Tool | Arguments (**required**) | What it does |
|---|---|---|
| `add_constraint` | **constraint_type**, context, **description**, plan_id, step_id | Record a rule or known-bad approach (e.g. do not edit generated files) so every later agent sees it via get_constraints. |
| `add_note` | agent_id, **plan_id**, step_id, **text** | Leave a free-text note on a plan for whoever picks it up next: what you did, what is left, what to watch out for. get_plan and resume return the notes. |
| `cancel_job` | **job_id** | Stop a verify job: its test command and every process it started are stopped. job_status then returns the cancelled result. |
| `complete_plan` | note, outcome, **plan_id**, ref, test_cmd, verify | Close a plan as completed (or failed) and save its strategy as a recipe for similar goals. verify: true runs the tests first (the plan stays open if they fail); note adds a handoff note. |
| `decompose` | expand_repo, files, focus_globs, focus_keywords, full, **goal**, language, max_files, max_steps, num_beams, relevant_only, scope, strict_greenfield, summary_only, suppress_creation_hints | Plan a change without saving it: which files it touches and in what order (dependencies first, tests last), with goal relevance and each file's role (named, dependency, dependent, test). Each step's read.tokens says how much it makes an agent read, so you can slice work for a builder by reading cost. Read-only. Same options as start_plan. Not worth it for a single-file fix. full: true adds symbols and the import graph. |
| `export_plan` | path, **plan_id** | Return a saved plan as a trammel.plan document (steps with their id and last verification), and write it to path when given. |
| `find_receipt` | limit, receipt_id, ref, test_cmd | Did suite X pass on commit Y? Look up verify_step receipts without running anything: by ref (a commit; default the working tree as it is now) and test_cmd, or by receipt_id. Each receipt says passed or failed, when it ran, whether this environment matches, and its evidence pointer for a claim. |
| `get_constraints` | constraint_type | List active constraints. Read these before editing. |
| `get_plan` | full, **plan_id** | Load a saved plan with its steps, step status, claims, each step's last verify_step outcome (verification) and handoff notes. Use it to pick up work another agent or session left. |
| `get_recipe` | full, **goal** | Return the saved recipe whose goal best matches this one, paraphrases included (similarity at least 0.55), or {recipe: null}. |
| `job_status` | **job_id**, waitSeconds | Wait for a verify job and get its result. Call it once: it waits until the job ends (completed, failed or cancelled, with the verify result) and returns. Do not poll. waitSeconds: 0 reads progress at once. |
| `resume` | full, **plan_id** | get_plan plus next_step: the first step with no passing verify_step (and not passed or skipped). Use it to continue a plan after a context summary or a handoff. |
| `save_recipe` | **goal**, outcome, strategy | Save a strategy that worked so get_recipe can return it for similar goals. |
| `start_plan` | expand_repo, files, focus_globs, focus_keywords, full, **goal**, language, max_files, max_steps, num_beams, persist, relevant_only, scope, strategy, strict_greenfield, summary_only, suppress_creation_hints | Plan a change that spans several files and save it. Use it when the files must change in dependency order, or when another agent or a later session will continue the work (get_plan, add_note). Skip it for a one- or two-file edit you can make now. Name the files in the goal or pass files: the plan starts from them, adds a few direct dependencies, dependents and tests ranked below them, and lists code before tests, each step with a role. Without named files it ranks the whole repo by goal words (15 files). Returns plan_id and each step's id. |
| `status` | none | Store location and counts of plans, steps, recipes, constraints and failures. |
| `verify_step` | background, edits, full_output, language, plan_id, ref, rerun, step_id, test_cmd, timeout_s, waitSeconds | Does this commit pass? Check the commit you are about to push or merge (ref: "HEAD"), or the working tree as it is: the tests run in a clean copy, never in your tree, and no plan is needed. The reply says PASS or FAIL in summary, lists each failed test with its message, and keeps a receipt keyed by the exact tree, command and environment; evidence is the pointer for a claim. The same tree and command asked again answers at once from the receipt (stored, with when it ran); rerun: true runs it again. Blocks until the run ends; waitSeconds returns a job_id early. edits checks files before you write them. With plan_id and step_id the outcome is also stored on that plan step. The copy keeps its build cache, so reruns rebuild only what changed. |

### Advanced tools (`TRAMMEL_MCP_SURFACE=all`; always callable by name)

| Tool | Arguments (**required**) | What it does |
|---|---|---|
| `available_steps` | **agent_id**, **plan_id** | Steps of a plan that are ready: pending or running, not claimed by another agent, and every step they depend on passed or skipped. |
| `claim_step` | **agent_id**, **plan_id**, **step_id** | Claim a step for one agent so others skip it. Refused (step_blocked) until the steps it depends on are passed or skipped. A claim expires after 10 minutes; claiming again refreshes it. |
| `deactivate_constraint` | **constraint_id** | Turn off a constraint that no longer applies. |
| `estimate` | language, scope | Count the source files a plan would analyze, to decide whether to pass scope first. |
| `explore` | expand_repo, files, focus_globs, focus_keywords, **goal**, language, max_files, max_steps, num_beams, relevant_only, scope, strict_greenfield, summary_only, suppress_creation_hints | Plan a change and return num_beams alternative step orderings (bottom_up, top_down, ...). Read-only. |
| `failure_history` | file_path, limit | Past failures and their fixes, optionally for one file. Check before editing a file that failed before. |
| `history` | **plan_id** | Beam outcomes recorded for a plan by the goal command (`trammel GOAL`) or migrated from 3.x: variant, steps completed, success, failure reason. |
| `list_plans` | status | List saved plans newest first (id, goal, status, step counts, times), optionally by status. |
| `list_recipes` | limit | List saved recipes, most recently updated first. |
| `list_strategies` | none | List the nine built-in beam strategies explore can use. |
| `merge_plans` | **plan_a_id**, **plan_b_id**, strategy | Save a new plan whose steps are plan A's then plan B's (or interleaved). |
| `prune_plans` | max_age_days, status | Delete plans not updated for max_age_days with the given status, plus their steps, notes, trajectories and constraints. Returns removed. |
| `prune_recipes` | max_age_days, min_success_ratio | Delete recipes not updated for max_age_days whose success ratio is below min_success_ratio (or that never succeeded). Returns removed. |
| `record_steps` | **steps** | Set the status of plan steps, e.g. skipped (verify_step already marks a passing step passed). Unknown ids are listed in not_found. |
| `release_step` | **agent_id**, **step_id** | Drop your claim on a step so another agent can take it. |
| `resolve_failure` | **error_type**, **file_path**, plan_id, **resolution**, step_id | Record what fixed an error in a file, so failure_history can tell the next agent. |
| `update_plan_status` | **plan_id**, **status** | Set a plan's status, e.g. failed when abandoning it. |
| `usage_stats` | none | Count of local usage events, recorded only when TRAMMEL_TELEMETRY=1. |
| `validate_recipes` | none | Check every recipe's files against the project; delete recipes whose files are all gone. Returns recipes_checked, files_missing, removed. |
| `verify_plan` | full_output, language, **plan_id**, ref, test_cmd, timeout_s | Run verify_step for each step of a saved plan that carries file content, in order, stopping at the first failure, and store each outcome on its step. Steps without content count as done. The whole call stops after 600 s with timed_out. |
