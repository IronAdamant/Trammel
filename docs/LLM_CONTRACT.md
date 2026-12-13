# Trammel JSON contract 4.0.0

Every CLI command and MCP tool returns one object.

Success:

```json
{"ok":true,"schema_version":"4.0.0"}
```

The command's fields sit next to those two. Keys are sorted. Output is one compact line unless `--human` is set.

Failure:

```json
{"ok":false,"schema_version":"4.0.0","code":"plan_not_found","message":"plan 3 was not found","hint":"Call list_plans for valid plan ids","retryable":false}
```

Exit codes: `0` success, `1` failure, `2` usage. MCP puts the same object in `structuredContent` and sets `isError` to true on failure. A tool whose result is a list sends `{"items": [...]}` over MCP, because `structuredContent` must be an object.

`schema_version` is `4.0.0`. The Rust MCP surface is 39 tools: `verify_plan`, `add_note`, `job_status`, `cancel_job`, `find_receipt`, `record_attempt`, `rollback_step`, and `emit_seam_defect` are included, and `record_step` / `create_plan` are not. Breaking changes wait for 5.0. `trammel.plan` exports keep `format_version` 1. The npm package is `@iron_adamant/trammel` (`npm i -g @iron_adamant/trammel`, `npx -y @iron_adamant/trammel mcp`). The installed commands stay `trammel` and `trammel-mcp`. The registry name is `io.github.IronAdamant/trammel` (`server.json`).

Older Python releases (3.x and before) are frozen and unsupported; they are not part of this repository.

Removed names `record_step` and `create_plan` return `code` `tool_removed` and name the replacement. `list_plans` does not accept `db_path`. A leftover `trammel.db` returns `legacy_sqlite` until `trammel migrate`.

`verify_step` caps `trace` at 4 KB (head and tail) and sets `truncated` when it cuts. Pass `full_output` true for the whole trace.

Since 4.5.0 a `verify_step` result that ran the tests also has:

- `copy`: `reused`, `files_written`, `path` (where the tests ran), `target` (the build output dir), `longest_path` (characters of the longest path a build would create there). `path_warning` is added on Windows from 240 characters. Past 259 the call fails with `code` `path_too_long`, and the hint names `TRAMMEL_VERIFY_CACHE`.
- `source`: `working_tree`, or `commit` with `commit` (the full id) and `ref` (as passed). A `ref` that names no commit fails with `bad_ref`.
- `left_behind`: `created`, `modified`, `deleted` counts; `line_endings_only` when some changes were only CRLF/LF; `files` with up to 5 `{path, change, now?}` (`change` is `created`, `modified`, `line_endings` or `deleted`; `now` is `LF`, `CRLF` or `mixed`); `files_more` for the rest.
- `failed_tests` on a failure the output shows: up to 8 `{name, excerpt}`, each excerpt at most 400 characters; `failed_tests_more` for the rest.
- `recorded: {plan_id, step_id}` when the call passed both (or `record_error`). The step then has `verification`: `passed`, `command`, `source`, `commit` and `ref` for a commit, `at` (Unix seconds), `elapsed_s`, and `excerpt` (at most 300 characters) for a failure. `get_plan`, `resume` and `export_plan` show it. `resume` adds `next_step` (the first step with no passing verification that is not passed or skipped, or null) and `next`.

Since 4.6.0:

- `start_plan` steps carry their `id` (the `step_id` other tools take). With `summary_only` the reply has `steps: [{id, step_index, file, action?, description}]`. `next` names the first step.
- A step for a file that does not exist yet has `role: "create"` and `action: "create"`; `analysis_meta.new_files` lists them, and `plan_source` is `named_files`.
- `recorded` is `{plan_id, step_id, status}`. A pass sets a pending, running or failed step to `passed`; a failure sets a passed step to `failed`; `skipped` and `completed` stay. The plan's `current_step` follows the first step not done, and a `pending` plan becomes `running`.
- Every `verify_step` reply has `status` (`completed` for a pass, `failed`, `cancelled`, or `running` with `job_id` when it returned early) and `summary` (one line starting `PASS`, `FAIL` or `CANCELLED`, naming the command and the tree, and for a failure the first failed test and its message or the next call).
- A run that started its test command keeps a receipt: the reply has `receipt: {id, plan_id, tree, at}` and `evidence` (`trammel:.trammel/store#plan-<p>/step-<s>`, the logical path also when `TRAMMEL_DB_PATH` moves the store). The receipt is a step of the plan with `kind: "receipts"`: `role: "receipt"`, `status` passed or failed, `receipt: {key, tree, label, command, env, env_vars, head, dirty, summary, failed_tests?, timed_out?}` and `verification` as on any step (with `commit` only when the tree tested is exactly that commit).
- `stored: {at, ran, note}` on a reply answered from a receipt (same tree, command and environment; not after a timeout). The step's `verification` then has `stored: true` and the receipt's `at`. `rerun: true` always runs.
- `find_receipt(ref?, test_cmd?, receipt_id?, limit?)` returns `{found, summary, receipts: [{receipt_id, passed, command, tree, ran, same_environment, evidence, commit?, elapsed_s?, excerpt?, timed_out?}], next?}`, newest first. It is marked `readOnlyHint`.
- `verify_step` takes `waitSeconds` (`background: true` is `waitSeconds: 0`); `job_status` takes `waitSeconds` (default: until the job ends; `wait_s` is still read). A job answer has `job_id`, `status`, `summary`, and when it ended `elapsed_s` and `result`.
- `decompose` and `start_plan` steps have `read: {bytes, tokens, with_deps_tokens}`; `analysis_meta.read_tokens` counts every planned file once.
- `export_plan` and `validate_recipes` are no longer marked `readOnlyHint` (one writes a file, the other deletes recipes).
- `complete_plan` takes `verify`, `note`, `test_cmd`, `ref` (and `timeout_s`, `language`, `full_output`, `rerun` as verify_step). The reply adds `completed: true`, `verify` (`success`, `source`, `commit`, `ref`, `elapsed_s`, `status`, `summary`, `stored`, `receipt`, `evidence`, `left_behind`, `tool_ledger`, `test_counts`) and `note_id`. A failed verify returns `{plan_id, completed: false, verify: <the verify_step reply>, hint}` and changes nothing.

Since 4.7.0:

- Every `verify_step` / `verify_fix` reply and receipt carries top-level `tool_ledger` (`[{tool, status: "PASS"|"FAIL"|"NOT_INSTALLED"|"UNSUPPORTED_ENV"|"NOT_RUN", evidence}]`) and parsed `test_counts` (`{runner, executed, passed, failed, skipped}`), failing closed on `executed == 0` or unexpected `skipped > 0` (`denominator_failure`).
- `verify_step` supports `verify_fix: true` (`base_ref`, `test_edits`, `test_files`) for dual-phase causal verification (`PRE_FIX_RED` on clean `base_ref`, then `POST_FIX_GREEN` on the patched tree, rejecting green-on-base with `code: "NON_CAUSAL_TEST_FAIL"`) and `preflight_uncommitted: true` (`PA-06` refusal on detached-HEAD worktrees / ref checkouts).
- `record_attempt` and `rollback_step` snapshot declared step files, store validated `<=12`-line `FailureCapsule` payloads (`failure_class`, `next_role`, `brief_attribution_checked: true`), evaluate the 3-question Stagnation Circuit Breaker after Gen 2 failure (`HALT_ESCALATE`), and roll back strictly scoped tracked/worker-created files without `git reset --hard`.
- `start_plan` accepts optional `seam_contracts` attached to steps as frozen `seam_refs`, and `emit_seam_defect` emits `SEAM_DEFECT_SIGNAL` reopening affected upstream steps when `reopen_count <= 1` and halting with `HALT_ESCALATE` when `reopen_count >= 2`.
- Read-only tools never create `.trammel/` on untouched repos (`#153`), `list_strategies`/`explore` use stored `trajectories` win rates, and all git subprocesses pass `--no-optional-locks` / `GIT_OPTIONAL_LOCKS=0`.

Argument schemas are served by `tools/list` (`src/catalogue.rs`). The result envelope files live in `schemas/`.
