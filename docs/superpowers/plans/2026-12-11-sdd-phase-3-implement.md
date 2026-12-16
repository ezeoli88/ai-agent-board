# SDD Phase 3 (Implement) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** "Send to Tasks" turns a validated spec into a server-driven chain:
- the spec's tasks run one after another on one spec branch, in the user's checkout;
- the server makes one commit per task;
- a final verification run follows;
- the chain ends in a "spec PR" card that pushes the branch and opens one PR.

**Architecture:**
- **Storage (migration 17).**
  - Task rows gain a `kind` (`standard | spec_task | spec_pr`), `spec_order`, `touches`, `commit_sha`, `extra_files`, `verification` and `run_note`.
  - Spec rows gain `branch_name`, `base_branch`, `base_commit` and `pr_task_id`.
  - While the chain holds the checkout, the spec's `status` is its run state: `generating` while any chain agent runs, `failed`/`cancelled` when stopped, `ready` when idle on the PR card. The repository lock is "no other spec of this repo is `sent` + `generating`", claimed atomically on the serialized DB connection.
- **Checkout git.** A new `services/checkout_git.rs` holds every git command the server runs in the user's checkout. It is a short, auditable allow-list. Its tests run only in throwaway repos under the OS temp dir.
- **Runs.**
  - A spec task runs as a normal task agent run (`plan_only: false`) with `cwd` = the checkout and a new implement prompt.
  - Its completion handler parses a `TASK_RESULT` verdict. It commits only on success, after checking that the branch and `HEAD` did not move.
  - The existing run-finished listener advances the chain: next task, then final verification, then the spec PR card.
- **Spec PR card.**
  - It reuses the task drawer and diff page; the diff comes from the stored `changes_data`, computed between commits.
  - "Create PR" pushes the spec branch **by name** and opens the PR. A chat message while In Review is "request changes": an agent run plus a server commit.
- **UI.**
  - "Send to Tasks" is enabled and shows a dirty-tree refusal with its file list.
  - The spec panel's sent stage shows chain progress with Retry (optional note) and "Cancel remaining tasks".
  - Board cards carry spec tags and cannot be dragged.
  - A banner warns while a chain runs.

**Tech Stack:**
- Rust + Axum 0.8 + rusqlite (`packages/server-rs`)
- React + TanStack Router/Query + Vitest/MSW (`packages/dashboard`)
- zod (`packages/shared`)

**Spec:** `docs/superpowers/specs/2026-12-11-sdd-spec-flow-design.md` (approved). Read §2 (anti-goals), §6 (step 5–6), §7.1, §7.3 (Implement task), §7.4 (all of it), §7.5 (Sent), §7.6 and §11. Phases 1–2 are on `poc-spec-imple` up to `041ab6e`.

## Calls made while planning (for the user to check)

1. **"Create PR" on the spec PR card does not merge `origin/<base>` into the spec branch.** It checks the branch and a clean tree, pushes the spec branch by name, and opens the PR.
   - Today's task flow merges the target branch first. In the user's checkout, a conflict would leave a half-done merge, and `resolve_conflicts` would have to `git add` in their repo.
   - Conflicts, if any, show on the PR and the user resolves them there or locally.
   - `resolve_conflicts` and `open_editor` refuse spec cards. This narrows design §7.4, which expected the merge plus conflict resolution.
   - *Replaced on 2026-12-12 by `2026-12-12-spec-pr-conflicts-and-editor.md`: Create PR looks for conflicts first, and the user can resolve them in VS Code.*
2. **Request changes on the spec PR card is the drawer chat while the card is In Review, before Create PR.**
   - The server runs an agent on the spec branch with the message and commits `Review changes: <first line>`.
   - After the PR exists, changes happen on the PR, outside agent-board. View PR, Mark as Merged and Mark as Closed stay.
3. **Server commits use the Agent Board identity per command** (`git -c user.name="Agent Board" -c user.email=agent@agent-board.local commit …`), as worktree tasks do today. The user's git config is never written: no `config`, no `remote set-url`, no `push -u`. The repository's own hooks run, and a failing hook fails that task with its output.
4. **Every task gets exactly one commit, empty if the agent changed nothing** (`--allow-empty`). T001 often only checks the environment.
5. **The base branch is the repository's `default_branch`:** the local branch if it exists, else `origin/<branch>`. The server does not fetch. The user pulls first if they want the latest base.
6. **Retry resumes the chain at its first unfinished step.** That step is one of:
   - a failed, canceled or never-started task;
   - the verification/PR step, if every task is done.

   Retry takes an optional note for the agent and a "Keep the current changes in my checkout" option. With the option, the run continues on top of the partial changes, which then land in that task's commit. Without it, the tree must be clean. The branch and `HEAD` checks always apply.
7. **"Cancel remaining tasks"** works only while no chain agent runs. It ends the chain: unfinished tasks become Canceled and the spec goes to stage `closed` with status `cancelled`. There is no PR with partial commits (design §7.4 step 5).
8. **Spec tasks are owned by the chain.** They cannot be started, executed, dragged or deleted by hand; Retry is the only way to run one again.
   - Deleting a spec is refused while its chain agent runs. Otherwise it deletes the spec's task rows too, with no git command.
   - The legacy `POST /api/specs/:id/approve` is removed. Legacy sent specs (with `task_id`) keep their read-only view.
9. **The spec list shows the chain state** ("Implementing…", "A task failed", "Stopped", "In review", "Done", "Cancelled"). The per-task count ("3 of 5") is shown in the spec panel and on the cards, not in the list.
10. **The final verification never commits.** If it leaves files changed, the card lists them as a warning, and Create PR refuses until the tree is clean.
11. **A server restart resets only spec chain runs.** An interrupted spec task becomes Failed; an interrupted verification or changes run on the spec PR card returns to In Review with the reason. Loose tasks keep today's behavior.
12. **Phase 2 leftovers R9 and R10 are fixed first (Task 0).**

## Global Constraints

**Safety: this phase writes to the user's real checkout**
- **Never start the server, never call an app endpoint, never register a repo** (AGENTS.md). Verify with unit, router, temp-repo and component tests only.
- **Git tests run only in throwaway repos** created under `std::env::temp_dir()` in a fresh `agent-board-git-test-<uuid>` directory.
  - Every test helper that runs git asserts that its path starts with `std::env::temp_dir()`, and panics otherwise.
  - No test runs git in this checkout.
- **The server's git commands in a checkout are exactly these** (all in `services/checkout_git.rs`):
  - `status --porcelain=v1 -z --untracked-files=all`
  - `symbolic-ref --short -q HEAD`
  - `rev-parse`
  - `show-ref --verify --quiet`
  - `switch -c <branch> <sha>`: once per spec, at send
  - `add -A`: only when committing a task's run
  - `commit` with the per-command identity
  - `diff`, `show`
  - `remote get-url origin`
  - `push origin refs/heads/<branch>:refs/heads/<branch>`
- **Never add `reset`, `clean`, `checkout`, `restore`, `stash`, `merge`, `rebase`, `branch -D`, `config` or `remote set-url`** for a checkout. Task 8 ends with a grep that proves it.
- Never run `git stash`, `checkout -- …`, `restore`, `clean` or `reset` on this repository yourself.

**Agents**
- No change to `agent/cli_runner.rs` is expected. Implement, verification and changes runs use `plan_only: false` and `read_dirs: vec![]`, like today's task runs. If a change becomes necessary, follow the **CLI Integration Cross-Check** in `CLAUDE.md`.
- A spec's runs use the spec's `agent_type` / `agent_model` / `agent_effort`. MiniMax is never offered for specs, so it never runs a spec task.

**Exact values**
- Verdict markers: `---TASK_RESULT_START---` / `---TASK_RESULT_END---`. JSON `{"result": "done" | "blocked", "tests": "pass" | "fail" | "n/a", "notes": "<text>"}`. Success means `result == "done"` and `tests` is `pass` or `n/a`.
- Spec branch: `spec/<slug>-<id8>`.
  - `slug` is the spec title lowercased, with each run of non-`[a-z0-9]` characters replaced by `-`, trimmed of `-`, and cut to 40 characters. An empty slug becomes `spec`.
  - `id8` is the first 8 characters of the spec id.
- Commit messages:
  - task commit: `T001 · <task title>`, with the generated task's id and title;
  - changes commit: `Review changes: <first line of the message, trimmed, max 72 chars>`.
- Task kinds: `standard`, `spec_task`, `spec_pr`. Old rows are `standard`.
- Status flows:
  - spec task: `draft` → `coding` → `done` | `failed` | `canceled`;
  - spec PR card: `coding` (verification or changes) → `awaiting_review` → `approved` (pushing) → `pr_created` → `done` (merged) | `canceled` (closed).
- Precondition error codes (HTTP 409, body `{error, message, code, details}`):
  - `DIRTY_TREE`, with `details` `[{field: "files", message: <path>}…]`;
  - `WRONG_BRANCH`;
  - `HEAD_MOVED`;
  - `CHAIN_RUNNING`.

**Copy and language**
- UI copy is English, using the exact strings given in the tasks.
- Text the agents write follows the brief's language.

**Commands**
- After changing `packages/shared`, run `npm run build:shared` from the repo root.
- Rust: `cd packages/server-rs && cargo test <filter>`. Never run a debug `cargo build`: a user process holds the debug exe.
- Dashboard: `cd packages/dashboard && npx vitest run <path>`.
- Typecheck: `npx tsc --noEmit`. It shows 16 pre-existing errors; add none.
- Lint is broken before this work (missing `eslint-config-next`); skip it.

**Commits**
- Commit after each task on `poc-spec-imple` with a conventional message and your Co-Authored-By trailer. Never push.

## Review Focus

1. **The user touches the checkout while the chain runs:** edits a file, commits, or switches branch.
   - Expected: the next step refuses with the reason (`DIRTY_TREE` with files, `WRONG_BRANCH`, or `HEAD_MOVED`). The task fails, nothing is committed, reverted or switched, and Retry works once the user fixes it.
   - Covered by tests in Tasks 2, 5, 6 and 7.
2. **The agent exits 0 without a valid verdict, reports failing tests, or runs git itself** (commits or switches).
   - Expected: the task fails with a specific reason and nothing is committed; its partial changes stay in the tree.
   - Covered by tests in Tasks 3 and 5.
3. **A server restart in the middle of a task, of the verification, or between two tasks.**
   - Expected: no task stays `coding` and no spec stays `generating`. The lock is released, and Retry resumes at the right step without duplicating commits.
   - Covered by tests in Tasks 4, 6 and 7.
4. **A dirty checkout at Send, Retry, Create PR or a changes request.**
   - Expected: refused with the file list. No task rows are created, no branch is created or switched, no push happens, and no agent starts.
   - Covered by tests in Tasks 6, 7, 8 and 9.
5. **Commit-time surprises:** a task that changes nothing, a repo hook that fails, files changed outside `touches`.
   - Expected, in order: an empty commit; a failed task with the hook's output and the changes kept; a done task listing "Also changed".
   - Covered by tests in Tasks 2, 4 and 5.

---

### Task 0: Phase 2 leftovers (R9, R10)

**Files:**
- Modify: `routes/specs.rs` (spec run setup and `start_spec_agent`); `routes/spec_runs.rs` if the setup is built there.
- Modify: `dashboard/src/features/specs/components/workspace/spec-run-log.tsx`, `dashboard/src/features/specs/hooks/use-spec-sse.ts`, and their tests.

**R9.** `resolve_agent_config_for_run` emits the "stored model/effort was dropped" warnings before `status: generating`. Phase 2's replay slice and the client's new-run reset therefore hide them.
- Carry the warnings in the run setup struct. Emit each as a `warn` log right after `emit_status(generating)` in `start_spec_agent`.
- Never emit `generating` before the claim: a refused claim must not create a run boundary.

**R10.**
- `SpecRunLog` follows new output from `useLayoutEffect`, not `useEffect`.
- `useSpecSSE` resets its terminal-event ref when a live `generating` starts a new run, so a stream dropped during a Retry reconnects.

- [ ] **Step 1: Write the failing tests.**
  - Router: a run whose stored model is stale replays the warning after the run boundary.
  - Hook: after a live error, then a live `generating`, then a stream error, the hook reconnects.
- [ ] **Step 2: Run** them and watch them fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test`, then `npx vitest run src/features/specs`, then `npx tsc --noEmit`. All pass, with 16 tsc errors.
- [ ] **Step 5: Commit** `fix: show dropped model warnings and keep the spec stream alive across retries`.

---

### Task 1: Chain fields on tasks and specs (migration 17, models, storage)

**Files:**
- Modify: `db/migrations.rs`, `models/task.rs`, `models/spec.rs`, `services/task_service.rs`, `services/spec_service.rs`.
- Modify: the `setup_db()` in `task_service.rs` tests.

**Interfaces:**
- Produces, in `models/task.rs`:
  - `TaskKind { Standard, SpecTask, SpecPr }` with serde/DB strings `standard|spec_task|spec_pr`, default `Standard`.
  - `SpecPrVerification { result: String, tests: String, notes: String, dirty_files: Vec<String> }` (serde).
- Produces, on `Task`:
  - `kind: TaskKind`
  - `spec_order: Option<i64>`
  - `touches: Vec<String>`
  - `commit_sha: Option<String>`
  - `extra_files: Vec<String>`
  - `verification: Option<SpecPrVerification>`
  - `run_note: Option<String>`
  - JSON columns parse like the spec's `parse_json_column`: NULL or invalid becomes empty or `None`.
- Produces, on `Spec`: `branch_name`, `base_branch`, `base_commit`, `pr_task_id` (all `Option<String>`), with `#[serde(skip_deserializing)]` on `UpdateSpecInput`.
- Produces, in `task_service`:
  - `pub fn create_chain_task(conn, input: &ChainTaskInput) -> Result<Task, AppError>`. `ChainTaskInput` holds every field of a spec task or spec PR row: `kind`, `spec_id`, `repository_id`, `title`, `description`, `spec_order`, `touches`, `status`, `branch_name`, `target_branch`, `base_commit` and the agent fields.
  - `pub fn list_spec_tasks(conn, spec_id) -> Result<Vec<Task>, AppError>`: `spec_task` rows ordered by `spec_order`, then the `spec_pr` row.
  - `UpdateTaskInput` gains `kind`, `commit_sha`, `extra_files`, `verification`, `run_note`, `base_commit`, written like the existing nullable fields.

**Migration 17**, description "SDD: implement chain":
- `tasks`:
  - `kind TEXT NOT NULL DEFAULT 'standard'`
  - `spec_order INTEGER`
  - `touches TEXT`, `commit_sha TEXT`, `extra_files TEXT`, `verification TEXT`, `run_note TEXT`
- `specs`: `branch_name TEXT`, `base_branch TEXT`, `base_commit TEXT`, `pr_task_id TEXT`.

- [ ] **Step 1: Write the failing tests:**
  - migration 17 on a DB with a phase-2 spec and an old task: the old task reads `kind == Standard` and empty `touches`/`extra_files`;
  - `create_chain_task` round-trips every field;
  - `list_spec_tasks` orders by `spec_order` with the PR card last and ignores other specs' tasks;
  - a task with invalid `touches` JSON reads as empty.
- [ ] **Step 2: Run** `cargo test migration_17 task_service` → FAIL.
- [ ] **Step 3: Implement.**
  - Add the columns to `TASK_COLUMNS`, `row_to_task`, the `INSERT`, `ALLOWED_UPDATE_COLUMNS`, the update macro list and the test `setup_db()`.
  - Add the spec columns to `SPEC_COLUMNS`, `row_to_spec` and `update_spec`.
- [ ] **Step 4: Run** `cargo test` → all pass.
- [ ] **Step 5: Commit** `feat(server): store implement chain fields on tasks and specs (migration 17)`.

---

### Task 2: Checkout git helpers (temp-repo tested)

**Files:**
- Create: `services/checkout_git.rs` (register it in `services/mod.rs`).
- Modify: `error.rs`.

**Interfaces:**
- Produces, in `error.rs`, `AppError::Precondition { code: &'static str, message: String, files: Vec<String> }`. It returns 409 with `{"error": "Conflict", "message", "code", "details": [{"field": "files", "message": <path>}…]}`. Existing variants are unchanged.
- Produces, in `checkout_git` (all `pub(crate) async fn`, `repo: &Path`):
  - `dirty_files(repo) -> Result<Vec<String>, AppError>`: tracked and untracked paths, renames as the new path. `exec_git` trims stdout, so parse the `-z` output by entries, never by fixed offsets from the start.
  - `current_branch(repo) -> Result<Option<String>, AppError>`: `None` when detached.
  - `head_sha(repo) -> Result<String, AppError>`
  - `resolve_base(repo, branch: &str) -> Result<String, AppError>`: the sha of `refs/heads/<branch>`, else `refs/remotes/origin/<branch>`, else `Validation("Base branch <branch> not found …")`.
  - `branch_exists(repo, name) -> Result<bool, AppError>`
  - `create_branch(repo, name, base_sha) -> Result<(), AppError>`
  - `commit_all(repo, message) -> Result<String, AppError>`: `add -A`, then commit with the Agent Board identity and `--allow-empty`. Returns the new sha. A non-zero commit fails with `Internal("Commit failed: <stderr or stdout>")`.
  - `changed_files(repo, from, to) -> Result<Vec<String>, AppError>`
  - `changes_data(repo, from, to) -> Result<String, AppError>`: the same `{files, diff}` JSON shape `agent_service::extract_changes_data` stores, computed only between the two commits, never from the working tree. Reuse that file's per-file JSON builder if it can take a commit range; otherwise mirror its fields exactly.
  - `origin_url(repo) -> Result<Option<String>, AppError>`
  - `push_branch(repo, name) -> Result<(), AppError>`, with `GIT_TERMINAL_PROMPT=0`.
  - `ensure_clean_on_branch(repo, branch, expected_head: Option<&str>) -> Result<(), AppError>`. It returns the first failure among:
    - `Precondition{WRONG_BRANCH}`: "The checkout is on `<current or detached HEAD>`. Switch to `<branch>` first."
    - `Precondition{HEAD_MOVED}`: "The spec branch moved outside agent-board (expected <7>, found <7>). Nothing was committed."
    - `Precondition{DIRTY_TREE}`: "The checkout has uncommitted changes. Commit or stash them first." with the files.
  - `ensure_on_branch(repo, branch, expected_head)`: the same checks without the clean-tree one (used by Retry with "keep changes").
- Test-only: `TestRepo::new()` creates a temp repo with one commit on `main` using `-c` identity flags, asserts that its path is under `std::env::temp_dir()`, and removes it on `Drop`. `TestRepo::write(path, text)`.

- [ ] **Step 1: Write the failing tests**, each in a `TestRepo`:
  - `dirty_files`: a modified file as the first entry, an untracked file in a subdirectory, and a renamed file are all listed; a clean repo gives `[]`.
  - `create_branch` switches; `branch_exists` sees it.
  - `commit_all`: with changes, it returns a new sha and its author is `Agent Board`; with no changes, it makes an empty commit.
  - `commit_all` with a failing `pre-commit` hook (write `.git/hooks/pre-commit` that exits 1) fails with "Commit failed:" and leaves the file uncommitted.
  - `changed_files`/`changes_data` between two commits ignore an uncommitted working-tree change.
  - `ensure_clean_on_branch` returns each code in the situations above.
  - `resolve_base` falls back to `origin/main` when only the remote ref exists. Create it with `update-ref` in the test.
  - `AppError::Precondition` renders the 409 body above.
- [ ] **Step 2: Run** `cargo test checkout_git` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test` → all pass. Check `git status` in this checkout: no change outside the source files.
- [ ] **Step 5: Commit** `feat(server): add checkout git helpers for the implement chain`.

---

### Task 3: Implement, verification and changes prompts; verdict parser

**Files:**
- Modify: `agent/sdd_prompts.rs`, `agent/sdd_output.rs`.

**Interfaces:**
- Produces, in `sdd_output.rs`:
  - `TaskVerdict { result: VerdictResult, tests: VerdictTests, notes: String }`
  - `VerdictResult { Done, Blocked }` and `VerdictTests { Pass, Fail, NotApplicable }` (serde `done|blocked`, `pass|fail|n/a`)
  - `TaskVerdict::is_success(&self) -> bool`
  - `pub fn parse_task_verdict(output: &str) -> Result<TaskVerdict, String>`: last block wins, fenced JSON is accepted (`strip_code_fence`), and the error text names what is wrong.
  - `pub fn verdict_failure_message(v: &TaskVerdict) -> String`:
    - `blocked` gives "The agent did not finish the task: <notes>";
    - `tests == fail` gives "The agent reported failing tests: <notes>".
- Produces, in `sdd_prompts.rs`:
  - `ImplementPromptInput<'a> { brief, spec_doc, task: &'a GeneratedTask, done: &'a [DoneTask], commands: &'a ProjectCommands, note: Option<&'a str> }` with `DoneTask { id, title, commit_sha }`, and `build_implement_prompt(&ImplementPromptInput) -> String`.
  - `VerificationPromptInput<'a> { spec_doc, commands }` and `build_verification_prompt`.
  - `ChangesPromptInput<'a> { brief, spec_doc, done: &'a [DoneTask], commands, request: &'a str }` and `build_changes_prompt`.

**Prompt rules** (all three; untrusted text fenced as in phase 2):
- **Implement:**
  - Red → Green → Refactor.
  - Run the tests that cover the change, using the project's `test` command.
  - Implement only this task, and nothing listed as out of scope.
  - **Never run any git command** (the server commits) and never switch branches.
  - Stay inside the repository.
  - If the task needs files outside `touches`, it may change them but must name them in `notes`.
  - End with exactly one verdict block.
- **Verification:**
  - Run `install` if it is needed to run the others, then `test`, `lint` and `build`, skipping `N/A` ones.
  - Fix nothing and change no file.
  - Report each command's outcome in `notes`, then give the verdict.
- **Changes:** like implement, applied to the user's request on the whole branch.
- **R3/R4 carry over.**
  - Markers appear only in prose; examples are never a complete marker pair.
  - The brief, the spec and the user's note or request override repository conventions and the agent's judgment. They never override the git, scope and output rules.

- [ ] **Step 1: Write the failing tests:**
  - parse a done/pass verdict, a fenced one, the last of two, `blocked`, `tests: fail`, a missing block, unknown `result`, and missing `notes` (the error names it);
  - each prompt contains its rules and the verdict format, and does not parse as a verdict;
  - the implement prompt includes the note when given and lists done tasks with short shas;
  - hostile text in the brief, spec, note or request stays fenced and does not end the prompt early.
- [ ] **Step 2: Run** `cargo test sdd_` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test` → all pass.
- [ ] **Step 5: Commit** `feat(server): add implement, verification and changes prompts and the task verdict parser`.

---

### Task 4: Chain state transitions (DB)

**Files:**
- Create: `services/spec_chain_service.rs`, with unit tests on an in-memory migrated DB.

**Interfaces** (sync, on `&Connection`; each multi-row change in one `unchecked_transaction`):
- **Pure helpers:**
  - `pub fn ensure_can_send(spec: &Spec) -> Result<(), AppError>`: stage `validate`, status `ready`, and a current validation with 0 gaps or a valid override (same rule as the dashboard's `canSendToTasks`).
  - `pub fn spec_branch_name(spec: &Spec) -> String`
  - `pub fn extra_files(changed: &[String], touches: &[String]) -> Vec<String>`:
    - normalize `./` prefixes, trailing `/` and `\`;
    - a touch matches the same path, or any path under it when it names a directory;
    - keep the input order.
- **Send:**
  - `pub fn begin_send(conn, spec_id, plan: &SendPlan) -> Result<Vec<Task>, AppError>`, with `SendPlan { branch_name, base_branch, base_commit }`. It:
    - re-checks `ensure_can_send`;
    - refuses with `Precondition{CHAIN_RUNNING}` ("Another spec is running in this repository's checkout.") when another spec of the same repository is `sent` + `generating`;
    - creates one `spec_task` per generated task: status `draft`, `spec_order` 1..n, title and description from the generated task, `touches`, `branch_name`, `target_branch = base_branch`, the spec's agent fields;
    - sets the spec to stage `sent`, status `generating`, with the plan fields.
  - `pub fn undo_send(conn, spec_id) -> Result<(), AppError>`: deletes the spec's chain tasks and restores stage `validate`, status `ready`, and empty plan fields.
- **Steps:**
  - `pub fn next_step(conn, spec_id) -> Result<ChainStep, AppError>`. `ChainStep` is:
    - `RunTask { task: Task, expected_head: String }`: the first spec task, by order, that is not `done`. `expected_head` is the previous task's `commit_sha`, or the spec's `base_commit`.
    - `Verify`: all tasks done and no PR card.
    - `Idle`: the PR card exists.
  - `pub fn claim_chain(conn, spec_id) -> Result<(), AppError>`: spec stage `sent`, status `failed|cancelled` → `generating`, with the same `CHAIN_RUNNING` check. Used by Retry.
  - `pub fn begin_task_run(conn, task_id, expected_head, note: Option<&str>) -> Result<Task, AppError>`: task `draft|failed|canceled` → `coding`, with `base_commit = expected_head`, `run_note = note`, `error = NULL`. The spec must be `generating`.
- **Task outcomes** (guarded `WHERE status = 'coding'`; return whether a row changed):
  - `pub fn record_task_committed(conn, task_id, commit_sha, changes_data, extra_files) -> Result<bool, AppError>`: → `done`.
  - `pub fn record_task_failed(conn, task_id, error) -> Result<bool, AppError>`: → `failed`.
- **Chain end:**
  - `pub fn stop_chain(conn, spec_id, status: SpecStatus) -> Result<(), AppError>`: `generating` → `failed` or `cancelled`.
  - `pub fn create_pr_task(conn, spec_id) -> Result<Task, AppError>`:
    - creates a `spec_pr` row: status `coding`, title = the spec title, `base_commit` = the spec's base commit, `branch_name`, `target_branch`;
    - sets the spec's `pr_task_id`.
- **PR card:**
  - `pub fn record_verification(conn, task_id, verification: &SpecPrVerification, changes_data) -> Result<(), AppError>`: → `awaiting_review`; the spec → `ready`.
  - `pub fn begin_pr_changes(conn, task_id, request) -> Result<Task, AppError>`: card `awaiting_review` → `coding` with `run_note = request`; the spec `ready` → `generating`, with the `CHAIN_RUNNING` check.
  - `pub fn record_pr_changes(conn, task_id, outcome: Result<(String, String), String>) -> Result<(), AppError>`:
    - the outcome is `Ok((commit_sha, changes_data))` or `Err(reason)`;
    - → `awaiting_review`, with `error` set on `Err` and cleared on `Ok`;
    - the spec → `ready`.
- **Cancel and PR end:**
  - `pub fn cancel_chain(conn, spec_id) -> Result<(), AppError>`: spec `sent` with status `failed|cancelled` and no PR card. Every not-`done` spec task → `canceled`; the spec → stage `closed`, status `cancelled`.
  - `pub fn close_spec_for_pr(conn, task_id, merged: bool) -> Result<(), AppError>`: the spec of a `spec_pr` → stage `closed`, status `ready` when merged, else `cancelled`.
- **Restart:** `pub fn reset_interrupted_chains(conn) -> Result<Vec<String>, AppError>` returns the task ids it changed:
  - every `spec_task` in `coding` → `failed` with "Interrupted by a server restart. Retry to run it again.";
  - every `spec_pr` in `coding` → `awaiting_review`. If its `verification` is NULL, it is set to `{result: "blocked", tests: "n/a", notes: <same text>, dirty_files: []}`; otherwise `error` is set to that text;
  - every spec `sent` + `generating` → `ready` if it has a PR card, else `failed`.
- **Delete:** `pub fn delete_chain_tasks(conn, spec_id) -> Result<Vec<String>, AppError>`.

- [ ] **Step 1: Write the failing tests:**
  - `begin_send` creates n ordered draft tasks and sets the spec fields;
  - a second spec of the same repo is refused with `CHAIN_RUNNING`;
  - `undo_send` restores;
  - `next_step` after 2 of 3 done returns task 3 with task 2's sha; with all done, `Verify`; with a PR card, `Idle`;
  - `begin_task_run` refuses a `done` task;
  - the guarded outcomes return `false` for a canceled task;
  - `record_verification` and `record_pr_changes` release the spec to `ready`;
  - `cancel_chain` refuses while `generating` and when a PR card exists;
  - `reset_interrupted_chains` covers each case, and a spec in stage `refine`+`generating` is left for `reset_interrupted_specs`;
  - `extra_files` handles `./src/a.rs`, a directory touch, `\` separators, and keeps order.
- [ ] **Step 2: Run** `cargo test spec_chain` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test` → all pass.
- [ ] **Step 5: Commit** `feat(server): implement chain state transitions`.

---

### Task 5: Finishing spec task and spec PR runs (commit on success)

**Files:**
- Modify: `services/agent_service.rs` (`handle_task_completion`).
- Tests: in that file's test module, with a `TestRepo` and an in-memory DB.

**Behavior.** `handle_task_completion` branches on `task.kind`. `standard` is unchanged. The repository path comes from `repo_service::get_repo_local_path`; without one, the run fails with "The repository has no local checkout".

- **`spec_task`:**
  - If the task is already `canceled`, do nothing (its changes stay).
  - If the run failed or the verdict is missing, invalid or unsuccessful, call `record_task_failed` with the runner error, `"The agent's report was missing or invalid: <parse error>"`, or `verdict_failure_message`.
  - Otherwise:
    - run `ensure_on_branch(repo, spec branch, Some(task.base_commit))`; on failure, record `failed` with its message;
    - else `commit_all(repo, "T00N · <title>")`; a commit error fails the task with its text;
    - else compute `changes_data(base_commit, sha)` and `extra_files(changed_files(base_commit, sha), touches)`;
    - then call `record_task_committed`.
  - The generated id comes from `spec_order` (`T{:03}`).
- **`spec_pr` with `verification` NULL (the verification run):**
  - Build `SpecPrVerification` from the verdict. On a parse or run error, use `{blocked, n/a, <reason>}`.
  - `dirty_files` = `dirty_files(repo)`.
  - If `HEAD` moved, append "The branch moved during the checks." to `notes`.
  - `changes_data(spec base_commit, branch tip)`.
  - Call `record_verification`.
- **`spec_pr` with `verification` set (a changes run):**
  - Same checks and commit as a spec task, with message `Review changes: …` from `run_note`.
  - `changes_data(spec base_commit, new sha)`.
  - Call `record_pr_changes`.
- Emit `status` and `data-change` events for the task (and `data-change` for the spec), as the standard path does.

- [ ] **Step 1: Write the failing tests**, each in a `TestRepo` on a spec branch, with a seeded spec, chain task and `AgentRunResult`:
  - a done/pass result commits `T001 · title` and stores sha, changes and extra files;
  - a no-change done result makes an empty commit;
  - `blocked`, `tests: fail`, a missing block and a runner error each fail the task with no new commit and the file still modified;
  - a canceled task stays canceled and uncommitted;
  - a commit made in the repo during the run fails the task with `HEAD_MOVED` text, and nothing else is committed;
  - a branch switched during the run fails with `WRONG_BRANCH` text;
  - a verification run stores the verdict and `dirty_files`, and sets `awaiting_review`;
  - a changes run commits `Review changes: …`, and its failure keeps `awaiting_review` with `error`.
- [ ] **Step 2: Run** `cargo test agent_service` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test` → all pass.
- [ ] **Step 5: Commit** `feat(server): commit spec task runs and record spec PR checks`.

---

### Task 6: Send to Tasks and the chain driver

**Files:**
- Create: `routes/spec_chain.rs` (register it in `routes/mod.rs`).
- Modify: `routes/spec_runs.rs` (the listener's `Task` arm), `routes/specs.rs` (router), `lib.rs` (startup reset order) and its router tests.

**Interfaces:**
- **`POST /api/specs/{id}/send`** → `200 Spec`. Steps:
  1. Load the spec and its repository. Require a local path, else `Validation("The repository has no local checkout")`.
  2. `ensure_can_send`.
  3. `dirty_files`: non-empty → `Precondition{DIRTY_TREE}`.
  4. `resolve_base(default_branch)`.
  5. Compute the branch name. If it exists, use `Conflict("Branch <name> already exists. Rename or delete it, then send again.")`. The server never deletes a branch.
  6. `begin_send`.
  7. `create_branch`. On error: `undo_send`, then return the error.
  8. `advance_chain` (spawned). Return the spec.
  9. Emit `data-change` for the spec and each created task.
- **`pub(crate) async fn advance_chain(state: &AppState, spec_id: &str)`** never fails; it logs and records instead. Depending on `next_step`:
  - **`RunTask`:**
    1. Run `ensure_clean_on_branch(repo, branch, Some(expected_head))`. On failure: `begin_task_run`, then `record_task_failed` with its message, then `stop_chain(failed)`. The task shows why.
    2. Otherwise `begin_task_run`, then start the agent: entity `Task`, `cwd` = repo path, `plan_only: false`, `build_implement_prompt` with the done tasks and project commands.
    3. A start error → `record_task_failed` + `stop_chain(failed)`.
  - **`Verify`:**
    1. `create_pr_task`, then `ensure_on_branch`.
    2. Start the verification run.
    3. Any failure → `record_verification` with `{blocked, n/a, <reason>}`.
  - **`Idle`:** nothing.
- **Listener** (`handle_finished_runs`, `Task { task_id }` arm):
  - Load the task. Ignore `standard` and not-found.
  - `spec_task`: `done` → `advance_chain`; `failed` → `stop_chain(failed)`; `canceled` → `stop_chain(cancelled)`.
  - `spec_pr`: nothing; completion already released the spec.
- **Events:** every task status the driver writes emits `status` on the task's stream plus `data-change` for the task and for the spec, as the standard task path does.
- **Startup:** `lib.rs` calls `spec_chain_service::reset_interrupted_chains` **before** `reset_interrupted_specs`. Each changed task gets an `Error` event with the interruption text.
- **Remove** `POST /api/specs/{id}/approve` and `approve_spec`.

- [ ] **Step 1: Write the failing tests** (router tests with a `TestRepo` registered as the repository's local path; agent start refused through the existing `minimax`/`track_for_test` tricks where a run must not really start):
  - a dirty checkout → 409 `DIRTY_TREE` with files; no tasks, still stage `validate`, branch unchanged;
  - a spec not sendable → 409;
  - another spec running in the repo → 409 `CHAIN_RUNNING`;
  - an existing branch name → 409;
  - a clean checkout: n tasks are created, the checkout is on `spec/<slug>-<id8>`, the spec is `sent`, and its fields are set;
  - `advance_chain` with a dirty tree fails the first task with `DIRTY_TREE` text and stops the spec;
  - the listener advances on a done task and stops on failed or canceled;
  - after all tasks are done, a PR card is created;
  - the startup order: an interrupted chain ends `failed` with the task failed, not double-processed;
  - `/approve` → 404 or 405.
- [ ] **Step 2: Run** `cargo test` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test` → all pass. Check `git status` here: only source changes.
- [ ] **Step 5: Commit** `feat(server): send a spec to Tasks and drive its chain in the checkout`.

---

### Task 7: Retry, cancel remaining tasks, and spec guards

**Files:**
- Modify: `routes/spec_chain.rs`, `routes/specs.rs`, `routes/tasks.rs` (list filter), `services/spec_service.rs` (`delete_spec`), and router tests.

**Interfaces:**
- **`POST /api/specs/{id}/resume`**, body `{note?: string, keep_changes?: bool}`:
  - The spec must be `sent` with status `failed|cancelled`; otherwise `Conflict`.
  - `claim_chain`.
  - `RunTask`: check with `ensure_clean_on_branch`, or `ensure_on_branch` when `keep_changes`. On a precondition failure, restore the spec's previous status with `stop_chain(spec_id, <previous status>)` and return the 409, so nothing changes. Otherwise `begin_task_run(note)` and start the run, as `advance_chain` does.
  - `Verify`: as `advance_chain`.
  - `Idle`: `Conflict`.
  - Returns the spec.
- **`POST /api/specs/{id}/cancel-chain`** → `cancel_chain`, then the spec, with `data-change` for the spec and the tasks.
- **`GET /api/tasks?spec_id=<id>`** filter: when given, returns `list_spec_tasks`.
- **Spec guards:**
  - `POST /specs/{id}/cancel` on stage `sent|closed` → `Conflict("Stop the running task from its card.")`.
  - `PATCH` changing `final_spec` on stage `sent|closed` → `Conflict`.
  - `DELETE /specs/{id}`:
    - refused with `Conflict` while the spec is `sent` + `generating`;
    - otherwise `delete_chain_tasks` runs in the same transaction as the spec delete (tasks first);
    - emits `data-change` `task deleted` per id.

- [ ] **Step 1: Write the failing tests:**
  - resume after a failed T002 runs T002 with the note stored;
  - resume with a dirty tree → `DIRTY_TREE` and the spec still `failed`;
  - resume with `keep_changes` and a dirty tree passes the precheck;
  - resume with all tasks done creates the PR card;
  - resume while another chain runs → `CHAIN_RUNNING`;
  - cancel-chain marks unfinished tasks canceled and closes the spec, and is refused while generating;
  - `?spec_id=` returns ordered tasks;
  - each guard above.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test` → all pass.
- [ ] **Step 5: Commit** `feat(server): retry and cancel a spec chain, guard sent specs`.

---

### Task 8: Spec cards in the task routes and MCP tools

**Files:**
- Modify: `routes/tasks.rs`, `mcp/tools.rs`, and router tests.

**Rules.** Each rule applies to the HTTP route and its MCP tool alike, through one shared guard function in `routes/tasks.rs`.
- `execute`, `start`, `approve-plan` and `extend` on `spec_task`/`spec_pr` → `Conflict("This task belongs to a spec chain. Use Retry on the spec.")`.
- `delete` on `spec_task`/`spec_pr` → `Conflict("Spec tasks are removed with their spec.")`.
- `resolve-conflicts` and `open-editor` on `spec_task`/`spec_pr` → `Conflict`.
- `request-changes` on `spec_pr` → `Conflict("Send the change request in the chat before creating the PR.")`.
- `GET /changes` on `spec_task`/`spec_pr` returns only the stored `changes_data` (between commits), or `{files: [], diff: ""}` when there is none. It never falls back to the checkout's working tree.
- **`cancel`:**
  - On a running `spec_task`: as today. The listener then stops the chain.
  - On a `spec_pr` in `coding`: cancel the agent only, without setting `canceled`. Its completion records the outcome and returns the card to `awaiting_review`.
- **`feedback`:**
  - On a running `spec_task`/`spec_pr`: forward to the agent, as today.
  - On a not-running `spec_task`: `Conflict("Use Retry on the spec.")`.
  - On a `spec_pr` in `awaiting_review`, this is the **changes request**:
    1. `ensure_clean_on_branch(branch, Some(<branch tip>))`.
    2. `begin_pr_changes(message)`.
    3. Emit the user's chat message as the feedback route does today.
    4. Start the run with `build_changes_prompt`.
    5. A start error → `record_pr_changes(Err)`.
- **`approve` on a `spec_pr`** in `awaiting_review`, through `create_spec_pr(state, task)`. It does not call `push_and_create_pr`'s merge path.
  1. `ensure_clean_on_branch(branch, Some(<branch tip>))`.
  2. `origin_url` must parse as GitHub or GitLab, with the same parsing and errors as today.
  3. Set `approved`.
  4. `push_branch`.
  5. Create the PR with head = branch and base = `spec.base_branch`. The body lists the tasks with their short shas and the verification result. Extract today's provider call into a helper that both paths use.
  6. Success → `pr_created` with `pr_url` and `pr_number`. Any failure → back to `awaiting_review` with the error, as `revert_to_awaiting_review` does.
- **`pr-merged` / `pr-closed`** on a `spec_pr`: as today, plus `close_spec_for_pr(merged)` and `data-change` for the spec.
- **Final grep step:** search `routes/spec_chain.rs`, `services/checkout_git.rs`, `services/spec_chain_service.rs` and the spec branches added in `routes/tasks.rs`/`agent_service.rs` for `"reset"`, `"clean"`, `"checkout"`, `"restore"`, `"stash"`, `"merge"`, `"rebase"`, `"-D"`, `"config"`, `"set-url"` used as git arguments. It must find none.

- [ ] **Step 1: Write the failing tests** (router tests with a `TestRepo`; no real push: a missing or non-GitHub `origin` gives the provider error, and the test asserts the card is back in `awaiting_review` with the error and nothing was pushed):
  - each guard above;
  - a changes request on a dirty tree → `DIRTY_TREE` and no run;
  - a changes request on a clean tree sets `coding` with `run_note`;
  - approve on a dirty tree → `DIRTY_TREE`;
  - approve on the wrong branch → `WRONG_BRANCH`;
  - approve without an `origin` → the provider error and the card back in review;
  - `pr-merged` closes the spec;
  - the MCP execute and delete tools refuse spec tasks.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test`, then `cargo build --release` → pass. Run the grep → no hits.
- [ ] **Step 5: Commit** `feat(server): spec task and spec PR rules in the task routes and MCP tools`.

---

### Task 9: Dashboard data and "Send to Tasks"

**Files:**
- Modify: `packages/shared/src/schemas/task.schema.ts`, `spec.schema.ts`, and both barrels.
- Modify: `dashboard/src/lib/api-client.ts`, `features/specs/hooks/use-spec-actions.ts`, `features/tasks/hooks/use-tasks.ts` (the `spec_id` filter), `features/specs/components/workspace/validation-summary.tsx`, `test/fixtures.ts`, and tests.

**Interfaces:**
- **Shared schemas:**
  - `TASK_KINDS = ['standard','spec_task','spec_pr']`, `TaskKindSchema`.
  - `SpecPrVerificationSchema {result, tests, notes, dirty_files}`.
  - `TaskSchema` gains:
    - `kind` (default `'standard'`)
    - `spec_order` (nullable)
    - `touches` (default `[]`)
    - `commit_sha` (nullable)
    - `extra_files` (default `[]`)
    - `verification` (nullable)
    - `run_note` (nullable)
    - `base_commit` (nullable, optional)
  - `SpecSchema` gains `branch_name`, `base_branch`, `base_commit`, `pr_task_id` (nullable). All are exported from both barrels.
- **`specsApi`:**
  - `send(id)` → `POST /specs/:id/send`
  - `resume(id, {note?, keep_changes?})`
  - `cancelChain(id)`
- **Hooks:** `useSendToTasks()`, `useResumeChain()`, `useCancelChain()`. Each invalidates the spec detail, the spec lists and `taskKeys.lists()`.
- **`useTasks`:** its filters accept `spec_id`.
- **Fixtures:** `createMockTask` defaults `kind: 'standard'`, `touches: []`, `extra_files: []`. `createMockChainTask(overrides)`.
- **`ValidationSummary`:**
  - "Send to Tasks" is enabled and calls `useSendToTasks`; the "Arrives in the next phase." hint is removed.
  - On `err.code === 'DIRTY_TREE'`, it shows an inline box:
    - "Your checkout has uncommitted changes. Commit or stash them, then send again."
    - the files (`err.details.files`), at most 20, then "and {n} more".
  - Other errors toast `err.message`.
  - The button is disabled while pending.

- [ ] **Step 1: Write the failing tests:**
  - the schemas parse an old task without the new fields (defaults applied) and a chain task;
  - the hooks POST the right URLs and invalidate the task lists;
  - Send POSTs `/send`;
  - a 409 `DIRTY_TREE` shows the box with files and the "and 3 more" cut;
  - another error toasts.
- [ ] **Step 2: Run** `npx vitest run src/features/specs src/features/tasks` → FAIL.
- [ ] **Step 3: Implement**, then run `npm run build:shared`.
- [ ] **Step 4: Run** the whole `npx vitest run`, then `npx tsc --noEmit` (16) → pass.
- [ ] **Step 5: Commit** `feat(dashboard): send a spec to Tasks`.

---

### Task 10: Spec panel sent stage and list hints

**Files:**
- Modify: `features/specs/components/workspace/sent-stage.tsx`, `features/specs/lib/stage.ts`.
- Create: `features/specs/components/workspace/chain-progress.tsx`, `retry-chain-dialog.tsx`, and tests.

**Behavior:**
- **`SentStage`:** a spec with `branch_name` shows `ChainProgress`. A legacy spec (no `branch_name`) keeps today's view unchanged.
- **Inconsistent state (design §7.7):** a spec with `branch_name` but no spec tasks shows an amber box: "This spec was sent, but its tasks are missing." It does not guess.
- **`ChainProgress({ spec })`** uses `useTasks({ spec_id })`.
  - Header: "Branch `{branch_name}` from `{base_branch}`" and "{done} of {total} tasks done".
  - One row per spec task:
    - `T{nnn} · {title}`, `StatusBadge` and the short commit sha when done;
    - "Also changed: {files}" when `extra_files` is non-empty;
    - clicking the row opens the task drawer.
  - **Running:** "Implementing in your checkout. Don't edit this repo until it finishes."
  - **Failed or cancelled spec:**
    - a box with "Task T{nnn} failed" or "Stopped at T{nnn}", plus the task's `error`;
    - buttons `Retry` (opens `RetryChainDialog`) and `Cancel remaining tasks`. The latter asks for confirmation: "Cancel the remaining tasks? The commits already made stay on the branch; no PR is created." with `Cancel remaining tasks` / `Keep`.
  - **When the PR card exists:**
    - a "Spec PR" row that opens it;
    - "View PR" when `pr_url` is set;
    - when the verification is not `done`, or tests `fail`, or `dirty_files` is non-empty: "Final checks reported problems", plus notes and dirty files.
  - **Closed:** "This spec is done." (status `ready`) or "This spec was cancelled." (status `cancelled`).
- **`RetryChainDialog`:**
  - title "Retry T{nnn}";
  - textarea "Note for the agent (optional)";
  - checkbox "Keep the current changes in my checkout" with the hint "Without it, your checkout must be clean.";
  - button `Retry`.
  - `DIRTY_TREE` shows the same file box as Task 9. Other errors toast.
  - The box component is shared; move it to `features/specs/components/workspace/dirty-tree-box.tsx` in this task if Task 9 inlined it.
- **`getListHint`** for stage `sent`, before the existing branches:
  - `generating` → "Implementing…" (info);
  - `failed` → "A task failed" (warning);
  - `cancelled` → "Stopped" (warning);
  - `ready` → "In review" (success).
  - Stage `closed`: `ready` → "Done" (muted); `cancelled` → "Cancelled" (muted).
  - A legacy sent spec keeps "Sent to Tasks".

- [ ] **Step 1: Write the failing tests:**
  - each state of `ChainProgress` with its copy;
  - Retry sends `{note, keep_changes}`;
  - cancel-chain confirms, then POSTs;
  - a row click opens the drawer;
  - the verification warning appears;
  - the legacy view is unchanged;
  - `getListHint` covers every case above.
- [ ] **Step 2: Run** → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the whole suite, then `tsc` (16) → pass.
- [ ] **Step 5: Commit** `feat(dashboard): show chain progress, retry and cancel in the spec panel`.

---

### Task 11: Board cards, actions and banner

**Files:**
- Modify:
  - `features/board/components/board-card.tsx`, `board-view.tsx`
  - `features/tasks/components/task-actions.tsx`, `task-drawer.tsx`, `task-chat.tsx`
- Create: `features/board/components/chain-banner.tsx`, `features/tasks/components/spec-task-info.tsx`, and tests.

**Behavior:**
- **`BoardCard`:**
  - A `spec_task` shows a tag with the spec title (truncated to 24) and `{spec_order}/{total}`. `total` is the spec's `generated_tasks.length`; the spec comes from `useSpecs({ repository_id })`.
  - A `spec_task` shows the short `commit_sha` when done.
  - A `spec_pr` shows a "Spec PR" tag, and "Checks failed" when its verification is not clean.
  - Drag is disabled for every non-`standard` card (the `disabled` option and the cursor class).
  - The drag handler also ignores non-standard tasks.
- **`TaskActions`, for `spec_task`:**
  - `draft` and `done`: none.
  - `coding`: Cancel.
  - `failed`/`canceled`: `Retry`, opening `RetryChainDialog` for the spec. No Delete, Start or Execute.
- **`TaskActions`, for `spec_pr`:**
  - `awaiting_review`: Create PR, without Delete.
  - `pr_created`: View PR, Mark as Merged, Mark as Closed, without Request changes.
  - `coding`: Cancel.
- **`TaskDrawer`:** shows `SpecTaskInfo` for non-standard tasks.
  - For a task: the commit, touches and "Also changed".
  - For the PR card: "Branch {branch_name} · {n} tasks" and the verification block.
- **`TaskChat`:**
  - A `spec_task` is read-only unless `coding`.
  - A `spec_pr` in `awaiting_review` keeps the input, with the placeholder "Ask for changes on the whole branch…". Sending posts `/feedback`, which is the server's changes request.
- **`ChainBanner`**, between `BoardHeader` and the board: when a spec of the selected repo is `sent` + `generating`, it shows "Running in your checkout · branch {branch_name} · don't edit this repo until it finishes".

- [ ] **Step 1: Write the failing tests:**
  - card tags and the sha;
  - drag disabled for a draft spec task, and the drag handler ignoring it;
  - the actions per kind and status, including "no Delete";
  - Retry opening the dialog;
  - the drawer info blocks;
  - chat read-only rules;
  - the banner shown and hidden.
- [ ] **Step 2: Run** `npx vitest run src/features/board src/features/tasks` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the whole `npx vitest run`, then `npx tsc --noEmit` (16, none new) → pass.
- [ ] **Step 5: Commit** `feat(dashboard): spec task and spec PR cards, chain banner`.
