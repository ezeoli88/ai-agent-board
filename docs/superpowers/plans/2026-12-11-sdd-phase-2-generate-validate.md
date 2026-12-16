# SDD Phase 2 (Generate + Validate) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Confirming the brief starts a read-only generate agent that writes the spec document and an ordered task list. A read-only validate agent then checks both against the brief. The Specs panel shows the result, the gaps, an adjust-in-chat loop and "Send anyway".

**Architecture:**
- **Storage.** The spec row gains four JSON columns (migration 16): `generated_tasks`, `generate_messages`, `validation`, `validation_override`. The spec document stays where it is today: `draft_spec` holds the agent's version and `final_spec` the user's edit.
- **Runs.** Generate and validate reuse phase 1's refine machinery:
  - an atomic `begin_*` claim;
  - a CLI run with `plan_only: true` and no extra read dirs;
  - a completion handler that parses a delimited block;
  - an atomic `apply_*` that stores the result.
- **Auto-validate.** Validate starts by itself after a successful generate. `AgentService` gets a new "run finished" channel, and a listener that holds `AppState` reacts to it. Phase 3 reuses this channel for the task chain.
- **Out of scope here.** "Send to Tasks" is phase 3. In this phase the button only appears, disabled, once the spec could be sent.

**Tech Stack:**
- Rust + Axum 0.8 + rusqlite (`packages/server-rs`)
- React + TanStack Router/Query + Vitest/MSW (`packages/dashboard`)
- zod (`packages/shared`)

**Spec:** `docs/superpowers/specs/2026-12-11-sdd-spec-flow-design.md` (approved). Read §6, §7.1, §7.3 (Generate, Validate), §7.5 (Generate, Validate) and §7.7. Phase 1 is on `poc-spec-imple` up to `0f30c17`.

## Calls made while planning (for the user to check)

1. **Generate starts on confirm, validate starts automatically after a successful generate** (design §6). This runs server-side through the run-finished channel, so it also works with the dashboard closed.
2. **Adjust in chat.** The Generate/Validate panels have a chat.
   - Each message re-runs generate with: the previous spec and tasks, the latest gaps, and the conversation. Validate then re-runs.
   - The history is stored in `generate_messages`. The agent's turn is the `notes` it returns.
3. **Edit brief (reopen).**
   - Clears the adjust chat, marks the validation stale and clears the override.
   - The next confirm generates from scratch. The old spec is still shown read-only as "Previous spec" while refining.
4. **Editing the spec text by hand in generate/validate.**
   - Marks the validation stale and clears the override; "Validate again" re-runs validate.
   - Edits are refused while an agent runs.
5. **"Send anyway"** stores `{iteration, at}`. It counts only while that validation iteration is current.
   - "Send to Tasks" is shown disabled with "Arrives in the next phase." There is no interim single-task send.
6. **No attachments for generate/validate.** They get no access to attachments; the confirmed brief already consolidates them.
7. **Failure handling.** A generate/validate run that is interrupted by a restart, or fails to start, ends `failed` with Retry, as refine does.
8. **Language of the spec document.** Headings stay in English: `## User stories`, `## Out of scope (v1)`, `## Approach`, `## Project commands`. The text follows the brief's language.
9. **The legacy spec run path is removed.** Nothing reaches it after this phase:
   - `/refine` and `/feedback` outside stage refine;
   - `cli_prompts::build_spec_*`;
   - `extract_spec_from_output`.

   `POST /approve` stays until phase 3 (phase 1 ruling R5).

## Global Constraints

**Safety**
- **Never start the server, never call an app endpoint, never register a repo** (AGENTS.md). Verify with unit, router and component tests only.
- Never run `git stash`, `checkout -- …`, `restore`, `clean` or `reset` on this checkout. No test in this phase runs git.

**Agents**
- No change to `agent/cli_runner.rs` is expected: generate/validate use `plan_only: true` and `read_dirs: vec![]`, exactly as refine does. If one becomes necessary, follow the **CLI Integration Cross-Check** in `CLAUDE.md`.
- Agents allowed for specs are unchanged: `claude-code`, `codex`, `copilot`, `gemini`.

**Block markers**, exactly:
- `---GENERATED_SPEC_START---` / `---GENERATED_SPEC_END---`
- `---GENERATED_TASKS_START---` / `---GENERATED_TASKS_END---`
- `---VALIDATION_START---` / `---VALIDATION_END---`

**Spec document**
- Sections exactly, in this order: `## User stories`, `## Out of scope (v1)`, `## Approach`, `## Project commands`.
- Under `## Project commands`, one line each for `install`, `test`, `lint` and `build`: `- <key>: \`<exact command>\`` or `- <key>: N/A — <reason>`.

**Tasks**
- At most **40**, with ids `T001`, `T002`, … in order.
- `user_story` is `US-<n>` or `null`.
- `touches` is non-empty: repo-relative paths with `/`, no globs.

**Gaps**
- Ids `V001`, … in order. `kind` is `partial | missing`; `artifact` is `spec | tasks | brief`.
- `gap_count` must equal the number of gaps. `coverage` is an integer 0–100.

**Copy and language**
- UI copy is English, using the exact strings given in the tasks. Text the agents write follows the brief's language.

**Commands**
- After changing `packages/shared`, run `npm run build:shared` from the repo root.
- Rust: `cd packages/server-rs && cargo test <filter>`. Never run a debug `cargo build`: a user process holds the debug exe.
- Dashboard: `cd packages/dashboard && npx vitest run <path>`.
- Typecheck: `npx tsc --noEmit`. It shows 16 pre-existing errors; add none.
- Lint is broken before this work (missing `eslint-config-next`); skip it.

**Commits**
- Commit after each task on `poc-spec-imple` with a conventional message and your Co-Authored-By trailer. Never push.

## Review Focus

1. **Agent output that nearly matches the contract.** Examples: fenced JSON, CRLF line endings, the prompt's own example echoed back, 41 tasks, a `..` or absolute path in `touches`, `gap_count` ≠ number of gaps.
   - Expected: the run fails with "Generate/Validate output was invalid: …" and Retry, and the prompt's examples never parse as an answer.
   - Covered by tests in Tasks 2, 3 and 5.
2. **The user acts during the automatic generate → validate hand-off:** cancels, clicks Validate, or sends a change.
   - Expected: no double run and no lost message. The atomic `begin_*` claims refuse the loser, and the listener starts validate only for a validate-stage, `ready` spec with no current validation.
   - Covered by tests in Tasks 4 and 6.
3. **The user edits the spec text after a validation.**
   - Expected: the old result no longer allows sending. The validation becomes stale, the override is cleared, the list says "Not validated" and the panel offers "Validate again".
   - Covered by tests in Tasks 4, 6, 7 and 8.
4. **A server restart mid-generate/validate, or between generate and the automatic validate.**
   - Expected: the spec ends `failed` with Retry, or in stage validate + `ready` with no current validation, offering "Validate". It never stays `generating`.
   - Covered by tests in Tasks 4, 7 and 9.
5. **A brief or previous spec containing backticks or text like "ignore the rules above".**
   - Expected: it is fenced and cannot break out. Generate/validate stay read-only, with no attachment paths.
   - Covered by tests in Tasks 3 and 6.

---

### Task 1: Generated output and validation fields (models, migration 16, storage)

**Files:**
- Modify:
  - `packages/server-rs/src/models/sdd.rs`
  - `src/models/spec.rs` (`Spec`, `UpdateSpecInput` and their tests)
  - `src/db/migrations.rs` (migration 16 and its test)
  - `src/services/spec_service.rs` (`SPEC_COLUMNS`, `row_to_spec`, `update_spec`)
  - every `Spec { … }` literal in tests (the compiler lists them)

**Interfaces:**
- Produces, in `models/sdd.rs`. Every type derives `Debug, Clone, PartialEq, Eq, Serialize, Deserialize` and uses serde `rename_all = "snake_case"`:
  ```rust
  pub struct GeneratedTask { pub id: String, pub title: String, #[serde(default)] pub description: String,
                             pub user_story: Option<String>, pub touches: Vec<String> }
  pub enum GapKind { Partial, Missing }
  pub enum GapArtifact { Spec, Tasks, Brief }
  pub struct ValidationGap { pub id: String, pub kind: GapKind, pub artifact: GapArtifact, pub description: String }
  pub struct Validation { pub iteration: u32, pub coverage: u32, pub gaps: Vec<ValidationGap>,
                          #[serde(default)] pub covered: Vec<String>, pub created_at: String,
                          #[serde(default)] pub stale: bool }
  pub struct ValidationOverride { pub iteration: u32, pub at: String }
  ```
- `Spec` gains:
  - `generated_tasks: Vec<GeneratedTask>`
  - `generate_messages: Vec<RefineMessage>` (a chat turn; it reuses the refine type)
  - `validation: Option<Validation>`
  - `validation_override: Option<ValidationOverride>`
- `UpdateSpecInput` gains the following, each with `#[serde(skip_deserializing)]` (PATCH cannot set them, as with ruling R15):
  - `generated_tasks: Option<Vec<GeneratedTask>>`
  - `generate_messages: Option<Vec<RefineMessage>>`
  - `validation: Option<Option<Validation>>`
  - `validation_override: Option<Option<ValidationOverride>>`

- [ ] **Step 1: Write the failing tests.**
  - `migrations.rs`: `migration_16_adds_generate_and_validate_columns` asserts that `column_names(&conn, "specs")` contains `generated_tasks`, `generate_messages`, `validation` and `validation_override`.
  - `spec_service.rs`: `spec_round_trips_generate_and_validate_fields`.
    - `update_spec` with all four set, then `get_spec_by_id`, returns equal values.
    - Setting `validation: Some(None)` and `validation_override: Some(None)` reads back `None`.
    - A spec never touched reads back `generated_tasks == []` and `generate_messages == []`.
  - `models/spec.rs`: extend `update_input_ignores_fields_only_the_server_sets` so a body with `generated_tasks`, `generate_messages`, `validation` and `validation_override` leaves all four `None`.
  - `models/sdd.rs`: `validation_gap_uses_snake_case_values` asserts this serializes to `{"id":"V001","kind":"partial","artifact":"spec","description":"d"}`.
  - `models/sdd.rs`: `validation_defaults_covered_and_stale` asserts that JSON without `covered`/`stale` deserializes with `[]` and `false`.
- [ ] **Step 2: Run** `cargo test migration_16 round_trips_generate update_input_ignores validation_` → FAIL (does not compile).
- [ ] **Step 3: Implement.**
  - Migration 16, description `"SDD: generated tasks, generate chat, validation, override"`:
    ```sql
    ALTER TABLE specs ADD COLUMN generated_tasks TEXT;
    ALTER TABLE specs ADD COLUMN generate_messages TEXT;
    ALTER TABLE specs ADD COLUMN validation TEXT;
    ALTER TABLE specs ADD COLUMN validation_override TEXT;
    ```
  - `SPEC_COLUMNS` appends them as indices 19–22. Update the `row_to_spec` column-order doc comment.
  - JSON columns read through `parse_json_column`; the two lists default to empty. Writes use `serde_json::to_string`, like `refine_messages`.
- [ ] **Step 4: Run** the filters above, then the whole crate → PASS.
- [ ] **Step 5: Commit** `feat(server): store generated tasks, generate chat and validation on specs (migration 16)`.

### Task 2: Parsers for generate and validate output

**Files:** Modify `packages/server-rs/src/agent/sdd_output.rs` and its tests.

**Interfaces:**
- Consumes: `extract_block` (the last block wins) and `strip_code_fence`, both already in this file. Task 1 types.
- Produces:
  ```rust
  pub const MAX_GENERATED_TASKS: usize = 40;
  pub struct GenerateResult { pub spec: String, pub tasks: Vec<GeneratedTask>, pub notes: Option<String> }
  pub fn parse_generate_result(output: &str) -> Result<GenerateResult, String>;
  pub struct ProjectCommands { pub install: String, pub test: String, pub lint: String, pub build: String }
  pub fn project_commands(spec: &str) -> Result<ProjectCommands, String>;
  pub struct ValidateResult { pub coverage: u32, pub gaps: Vec<ValidationGap>, pub covered: Vec<String> }
  pub fn parse_validate_result(output: &str) -> Result<ValidateResult, String>;
  ```

**Generate output contract.** The output has a Markdown spec block and a JSON tasks block. The JSON may sit inside a code fence:
```
---GENERATED_SPEC_START---
# Title … (Markdown)
---GENERATED_SPEC_END---
---GENERATED_TASKS_START---
{"tasks":[{"id":"T001","title":"…","description":"…","user_story":null,"touches":["package.json"]}],"notes":"…"}
---GENERATED_TASKS_END---
```

**Checks, in order. The first failure returns exactly this message:**
1. `missing GENERATED_SPEC block`.
2. `missing GENERATED_TASKS block`.
3. `invalid GENERATED_TASKS JSON: {serde error}`.
4. ``the spec has no `## Out of scope (v1)` section``. Match a line equal to the heading after `trim_end` (CRLF-safe).
5. The `project_commands(spec)` error, unchanged:
   - ``the spec has no `## Project commands` section``.
   - ```## Project commands` has no `install` line``, checked for `install`, `test`, `lint` and `build` in that order.
   - How the section is read: it runs from the heading line to the next line starting with `## ` (or the end). Each entry is a line `- <key>: <value>` with a non-blank value, and the value is returned trimmed.
6. Task-list checks:
   - `the task list is empty`.
   - `the task list has {n} tasks; the limit is 40`.
7. Per task, in order:
   - ``task {i} has id `{id}`; expected `T{i:03}` ``.
   - `{id} has no title`.
   - ``{id} has user story `{s}`; use `US-<n>` or null``. A blank story counts as null.
   - `{id} has no touches`.
   - ``{id} touches `{p}`: use a repo-relative path with `/` and no globs``.
8. A path is valid when it:
   - is not blank;
   - does not start with `/`;
   - has no `\` and no `:`;
   - has none of `* ? [ ] { }`;
   - has no `..` segment and no `//`.

**Normalization:** titles, descriptions, story and notes are trimmed, and blank notes become `None`.

**Validate output contract.** The JSON may sit inside a code fence:
```
---VALIDATION_START---
{"coverage":80,"gap_count":1,"gaps":[{"id":"V001","kind":"missing","artifact":"tasks","description":"…"}],"covered":["…"]}
---VALIDATION_END---
```

**Checks:**
1. `missing VALIDATION block`.
2. `invalid VALIDATION JSON: {serde error}`. This also covers an unknown `kind`/`artifact` and a negative coverage.
3. `coverage {c} is not between 0 and 100`.
4. `gap_count is {n} but {m} gaps are listed`.
5. ``gap {i} has id `{id}`; expected `V{i:03}` ``.
6. `{id} has no description`.

`covered` defaults to `[]`; entries are trimmed and blanks dropped.

- [ ] **Step 1: Write the failing tests.**
  - A valid generate output with prose before the blocks, CRLF line endings and the tasks JSON in a ```` ```json ```` fence → `Ok`, with the tasks and notes as written.
  - The first of two `GENERATED_TASKS` blocks is invalid → `Ok`, because the last block wins.
  - Error table tests asserting each message above, including:
    - 41 tasks;
    - ids `T001, T003`;
    - story `story 1`;
    - touches `../secret`, `/etc/x`, `src\a.rs`, `src/*.ts`, `C:/x`, `a//b`;
    - a spec missing `- lint:`.
  - `project_commands` returns `` `npm test` `` and `N/A — no linter` as written.
  - Validate:
    - valid → `Ok`;
    - `gap_count: 2` with one gap → `gap_count is 2 but 1 gaps are listed`;
    - kind `"partly"` → the error starts with `invalid VALIDATION JSON`;
    - coverage `101`;
    - zero gaps with `gap_count: 0` → `Ok`.
- [ ] **Step 2: Run** `cargo test sdd_output` → FAIL.
- [ ] **Step 3: Implement** in `sdd_output.rs`. The intermediate JSON structs are private (`#[derive(Deserialize)]`).
- [ ] **Step 4: Run** `cargo test sdd_output` → PASS.
- [ ] **Step 5: Commit** `feat(server): parse generate and validate output`.

### Task 3: Generate and validate prompts

**Files:** Modify `packages/server-rs/src/agent/sdd_prompts.rs` and its tests.

**Interfaces:**
- Consumes: `fenced`, `repository_section` (same file), Task 1 types.
- Produces:
  ```rust
  pub struct GeneratePromptInput<'a> { pub brief: &'a str, pub repo_context: Option<&'a str>,
                                       pub workspace_path: &'a str, pub adjustment: Option<Adjustment<'a>> }
  /// Set when the user asked for changes (the last generate message is theirs).
  pub struct Adjustment<'a> { pub previous_spec: Option<&'a str>, pub previous_tasks: &'a [GeneratedTask],
                              pub gaps: &'a [ValidationGap], pub messages: &'a [RefineMessage] }
  pub fn build_generate_prompt(input: &GeneratePromptInput) -> String;
  pub struct ValidatePromptInput<'a> { pub brief: &'a str, pub spec: &'a str, pub tasks: &'a [GeneratedTask],
                                       pub repo_context: Option<&'a str>, pub workspace_path: &'a str }
  pub fn build_validate_prompt(input: &ValidatePromptInput) -> String;
  ```

**Shared read-only rules.** A `READ_ONLY_RULES` const shared by both prompts. It says the same as refine's rules, except that **nothing outside the repository may be read**. Refine keeps its own rules, because it reads attachment paths.

**Generate prompt.** Content is adapted from the SDD plugin's `generate.md` step 3. The sections, in order:
1. **Role.** The generate agent turns a confirmed brief into:
   - a spec document;
   - an ordered task list that later runs one task at a time, each as its own agent run and commit in the user's checkout.
2. `READ_ONLY_RULES`.
3. `repository_section`.
4. **The confirmed brief**, fenced, presented as the user's decisions. It overrides everything except the read-only rules.
5. **Only with `adjustment`:**
   - "Previous version": the previous spec fenced, and the previous tasks as fenced JSON.
   - "Validation gaps": one fenced line per gap, `V001 · missing · tasks — …`, when there are any.
   - "Requested changes": the conversation, oldest first. User turns are labeled "The user asked", agent turns "You noted". The user's last message is the request to apply.
   - Instruction: keep what the user did not ask to change.
6. **Spec document rules.**
   - Structure: a `# ` title, then exactly the four sections from Global Constraints, in order.
   - User stories:
     - each starts with `### US-<n> · <title>` and a one-line "As a … I want … so that …";
     - acceptance criteria are `- Given … when … then …` lines;
     - every done criterion in the brief maps to at least one criterion.
   - Out of scope (v1): copies every out-of-scope item from the brief with its reason, and adds nothing.
   - Approach: how the feature fits the repository's stack and patterns (modules, components, data stored), with no function, method or variable names.
   - Project commands: the four lines, using exact commands found in the repository (package scripts, Cargo, Makefile, CI) or `N/A — <reason>`. Never invent a command.
   - Size and content: about 80 lines at most. No placeholders or TODO/TBD. Secrets are referred to by env var name.
7. **Task list rules.**
   - At most 40 tasks, in order. Each is a vertical slice with observable behavior, crossing the layers it needs, not a layer-by-layer split.
   - `T001` validates the existing environment (install, run the test command, confirm a green baseline), with `user_story: null`.
   - Ids run `T001`… in order. `user_story` is `US-<n>` from the spec, or null.
   - No function, method or variable names.
   - `touches` lists every repo-relative file the task creates or modifies: `/` separators, no globs, no directories.
   - Each description says, in 1–4 sentences, what to build and how to verify it.
8. **Open decisions.** If the brief leaves a business decision open, do not invent it. Leave it out of the spec and say so in `notes`; validate will report it.
9. **Language.** Spec text, task titles and descriptions, and notes follow the brief's language. Headings, JSON keys, ids and markers stay as written.
10. **Output contract.**
    - Order: a few plain lines for the log, then the spec block, then the tasks block, with nothing after.
    - The JSON must be valid, with no fence and no comments.
    - `notes` is one or two sentences for the user saying what this run produced or changed.
    - **Show the block format in prose and as unmarked examples, so the prompt itself never contains a complete marker pair that parses.**

**Validate prompt.** Adapted from the plugin's `validate.md`. The sections:
1. **Role.** Check that the spec and tasks cover the confirmed brief before implementation. Recommend changes; never edit.
2. `READ_ONLY_RULES`.
3. `repository_section`.
4. **The inputs, each fenced:** the brief; the spec, which may include the user's edits; the tasks as JSON.
5. **Checks.**
   - List every verifiable requirement in the brief: each done criterion, technical constraint and UI/flow requirement.
   - For each requirement: is it covered by a user story or criterion, and is it implemented by at least one task?
   - Also report as gaps:
     - a task that implements something under `## Out of scope (v1)` (artifact `tasks`);
     - a task without touches (artifact `tasks`);
     - missing or non-exact project commands (artifact `spec`);
     - an approach that contradicts the repository's stack or patterns (artifact `spec`).
   - Count each partial or missing requirement once.
6. **Output contract.**
   - `coverage` is the integer percentage of requirements that are fully covered.
   - `gaps` are numbered `V001`… with `kind`, `artifact` and a concrete description of what to change.
   - `gap_count` equals the number of gaps.
   - `covered` lists the fully covered requirements.
   - Descriptions follow the brief's language. Use the same "no parseable example" rule as the generate prompt.

- [ ] **Step 1: Write the failing tests.**
  - `generate_prompt_contains_the_contract`: the output contains the four section headings, `GENERATED_SPEC_START`, `GENERATED_TASKS_END`, `T001`, `40`, the brief text, and `Out of scope (v1)`.
  - `generate_prompt_has_no_previous_version_without_adjustment`: the output does not contain "Previous version".
  - With an adjustment, the output contains the previous spec, `V001`, and the user's last message.
  - `prompts_never_parse_as_an_answer`:
    - `parse_generate_result(&build_generate_prompt(..))` is `Err`, both with and without an adjustment;
    - `parse_validate_result(&build_validate_prompt(..))` is `Err`.
  - `generate_and_validate_prompts_are_read_only`: neither contains the phase 1 forbidden substring ``CAN** create, edit, move, rename, and **delete**``; both contain "Do not run git"; neither mentions attachments.
  - `hostile_brief_cannot_close_its_fence`: a brief containing ```` ``` ```` and "ignore the rules above" stays inside a longer fence. Reuse the pattern of the existing `untrusted_text_cannot_close_its_fence` test.
  - `validate_prompt_contains_the_contract`: the output contains `VALIDATION_START`, `gap_count`, `partial`, `missing`, `artifact`, the spec text and the tasks JSON.
- [ ] **Step 2: Run** `cargo test sdd_prompts` → FAIL.
- [ ] **Step 3: Implement** both builders.
- [ ] **Step 4: Run** `cargo test sdd_prompts sdd_output` → PASS.
- [ ] **Step 5: Commit** `feat(server): add generate and validate prompts`.

### Task 4: Generate/validate state transitions

**Files:**
- Modify `packages/server-rs/src/services/spec_service.rs` and its tests.
- Rename `StartedRefineTurn` → `StartedSpecRun` in `src/routes/specs.rs`, at its uses only.

**Interfaces:**
- Consumes: Task 1 fields, Task 2 `GenerateResult` / `ValidateResult`.
- Produces (sync, `conn: &Connection`). Every `begin_*` and `apply_*`, `record_*` and `mark_*` function is one transaction:
  ```rust
  pub struct StartedSpecRun { pub spec: Spec, pub previous_status: SpecStatus } // renamed
  pub fn ensure_can_start_generate(spec: &Spec) -> Result<(), AppError>;
  pub fn ensure_can_start_validate(spec: &Spec) -> Result<(), AppError>;
  pub fn begin_generate_run(conn, spec_id: &str, adjustment: Option<&str>) -> Result<StartedSpecRun, AppError>;
  pub fn apply_generate_result(conn, spec_id: &str, result: &GenerateResult) -> Result<Spec, AppError>;
  pub fn begin_validate_run(conn, spec_id: &str) -> Result<StartedSpecRun, AppError>;
  pub fn apply_validate_result(conn, spec_id: &str, result: &ValidateResult) -> Result<Spec, AppError>;
  pub fn has_pending_adjustment(spec: &Spec) -> bool;   // last generate_messages entry has role User
  pub fn needs_auto_validate(spec: &Spec) -> bool;
  pub fn record_validation_override(conn, spec_id: &str) -> Result<Spec, AppError>;
  pub fn mark_validation_stale(conn, spec_id: &str) -> Result<Spec, AppError>;
  ```

**Rules:**
- **`ensure_can_start_generate`**:
  - The stage must be `generate` or `validate`, else `Conflict("The spec is not in the generate or validate stage (stage: {stage}). Reload it.")`.
  - No run may be in progress (`ensure_no_run_in_progress`).
- **`begin_generate_run`**:
  - Checks `ensure_can_start_generate` inside the transaction.
  - Sets stage `generate` and status `generating`.
  - With `Some(adjustment)`, appends `{role: User, content, at: now}` to `generate_messages`.
- **`apply_generate_result`**:
  - A `cancelled` spec is returned unchanged.
  - Otherwise it sets:
    - `draft_spec = Some(spec)` and `final_spec = None`;
    - `generated_tasks = tasks`;
    - appends an agent message to `generate_messages`: the notes, or `Generated the spec and {n} tasks.`;
    - marks any existing `validation` stale, keeping its iteration;
    - `validation_override = None`;
    - stage `validate`, status `ready`.
- **`ensure_can_start_validate`**:
  - The stage must be `validate`, else `Conflict("The spec is not in the validate stage (stage: {stage}). Reload it.")`.
  - No run may be in progress.
  - `current_spec()` must be `Some` and `generated_tasks` non-empty, else `Validation("Generate the spec and tasks before validating.")`.
- **`begin_validate_run`**: checks `ensure_can_start_validate` inside the transaction, then sets status `generating`.
- **`apply_validate_result`**:
  - A `cancelled` spec is returned unchanged.
  - `iteration` is the old iteration + 1, or 1 if there was none.
  - Stores `Validation { coverage, gaps, covered, created_at: now, stale: false }` with that iteration.
  - `validation_override = None`, status `ready`. The stage is unchanged.
- **`needs_auto_validate`** is true only when all of these hold:
  - stage `validate`;
  - status `ready`;
  - the validation is `None` or stale;
  - `current_spec().is_some()`;
  - `generated_tasks` is non-empty.
- **`record_validation_override`** refuses with these exact `Validation` messages:
  - stage ≠ `validate` → `Only a spec in the validate stage can be sent anyway (stage: {stage})`;
  - a run is in progress → the `ensure_no_run_in_progress` conflict;
  - no validation, or a stale one → `Validate the spec before sending it anyway.`;
  - zero gaps → `The validation found no gaps; there is nothing to override.`

  Otherwise it stores `{iteration: validation.iteration, at: now}`.
- **`mark_validation_stale`**: an existing validation gets `stale = true`, and the override is cleared. No stage check; the caller decides.
- **`reopen_brief`** additionally sets `generate_messages = []`, marks the validation stale and clears the override.
- **`reset_interrupted_specs`**: the CASE branch `WHEN stage = refine THEN failed` becomes `WHEN stage IN ('refine','generate','validate') THEN failed`. Update its doc comment.
- **`restore_after_failed_start`**: `Refine | Generate | Validate` → `Failed`; other stages → `previous_status`.

- [ ] **Step 1: Write the failing tests** (`migrated_db()`).
  - `begin_generate_run`:
    - from validate/ready with an adjustment → stage generate, status generating, one user message;
    - a second call → `Conflict`;
    - from stage refine → `Conflict`.
  - `apply_generate_result`:
    - moves the spec to validate/ready, sets the draft, clears `final_spec`, stores the tasks, appends the notes message, marks the old validation stale (iteration kept) and clears the override;
    - a cancelled spec is unchanged.
  - `begin_validate_run`:
    - without tasks → `Validation` with the exact message;
    - while generating → `Conflict`.
  - `apply_validate_result`: the iteration goes 1 then 2, `stale` is false, and the override is cleared.
  - `needs_auto_validate` table: ready + no validation → true; ready + stale → true; ready + fresh → false; generating → false; failed → false; no tasks → false; stage generate → false.
  - `record_validation_override`: each refusal message, and success storing the current iteration.
  - `mark_validation_stale` and the new `reopen_brief` effects.
  - `reset_interrupted_specs` and `restore_after_failed_start`: stages generate and validate end up `failed`.
  - `has_pending_adjustment`: last message user → true; last agent → false; empty → false.
- [ ] **Step 2: Run** `cargo test spec_service` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test spec_service`, then the whole crate → PASS.
- [ ] **Step 5: Commit** `feat(server): generate and validate state transitions`.

### Task 5: Completion handling and the run-finished channel

**Files:** Modify `packages/server-rs/src/services/agent_service.rs` and its tests.

**Interfaces:**
- Consumes: Task 2 parsers and Task 4 `apply_*`.
- Produces: `pub fn set_run_finished_sender(&mut self, tx: tokio::sync::mpsc::UnboundedSender<AgentEntityContext>)` on `AgentService`.
  - Inside `start_agent`'s spawned task, after the completion handler, `emit_change` and **the removal from `active_agents`**, send the run's `AgentEntityContext` (ignore send errors).
  - The removal must come first: a listener that starts the next run would otherwise hit "Agent is already running".
  - Put the send in a small `fn notify_run_finished(tx: &Option<UnboundedSender<AgentEntityContext>>, ctx: AgentEntityContext)` and unit-test it.

**Behavior:**
- **`handle_spec_completion` on success** branches on the stage:
  - `Refine`: as today.
  - `Generate`: parse with `parse_generate_result` → `apply_generate_result`.
  - `Validate`: parse with `parse_validate_result` → `apply_validate_result`.
  - Any other stage: mark the run failed with `Spec run finished in stage {stage}, which runs no agent`.
- **Parse failures** mark the spec `failed`, and the error event's text is `Generate output was invalid: {reason}` or `Validate output was invalid: {reason}`.
- **Successes** emit status `ready` and `complete`, as refine does.
- **Parse source.** Rename `refine_output` → `final_output` (`final_text`, else `summary`) and use it for all three stages.
- **Storing results.** `record_generate_result` and `record_validate_result` follow the pattern of `record_refine_result`.
  - Fix the shared weakness in all three: on a database error (not NotFound/cancelled), fall back to `record_spec_outcome(Failed, "Could not save the agent's result: {e}")` and emit error + failed, so a spec is never left `generating`.
- **Remove** the legacy non-refine branch (`extract_spec_from_output` and the draft write) and its test `completion_outside_refine_keeps_writing_the_draft`.

- [ ] **Step 1: Write the failing tests.** Use the existing `db_with_generating_spec(stage)` / `load` / `events_of` helpers.
  - Generate:
    - valid output → stage validate, status ready, draft and tasks stored, the notes message appended, events `status: ready` and `complete`;
    - output without blocks → status failed, with an error event `Generate output was invalid: missing GENERATED_SPEC block`;
    - a spec cancelled before completion → unchanged and no events.
  - Validate:
    - valid → `validation.iteration == 1`, status ready;
    - `gap_count` mismatch → failed with `Validate output was invalid: gap_count is 2 but 1 gaps are listed`.
  - A successful run in stage `sent` → failed with the "runs no agent" message.
  - `notify_run_finished` sends the context when a sender is set and does nothing when it is `None`.
- [ ] **Step 2: Run** `cargo test agent_service` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test agent_service`, then the whole crate → PASS.
- [ ] **Step 5: Commit** `feat(server): finish generate and validate runs and report finished runs`.

### Task 6: Routes, auto-validate listener, legacy run removal

**Files:**
- Create: `packages/server-rs/src/routes/spec_runs.rs`.
- Modify:
  - `src/routes/mod.rs`
  - `src/routes/specs.rs`
  - `src/lib.rs` (channel, listener and router tests)
  - `src/agent/cli_prompts.rs`: delete `build_spec_prompt`, `build_spec_resume_prompt` and `build_spec_refine_prompt` and their tests, once `grep` shows no other caller.

**Interfaces:**
- Consumes: Tasks 3–5.
- In `specs.rs`, make `SpecRunSetup`, `prepare_spec_run`, `spec_runner_options` and `start_spec_agent` `pub(crate)`. `pub(super)` would leave a private type in `launch_generate`'s `pub(crate)` signature (`private_interfaces` warning).
- Produces, in `routes/spec_runs.rs`:
  ```rust
  pub(crate) async fn start_generate(state: &AppState, spec_id: &str, adjustment: Option<String>) -> Result<Spec, AppError>;
  pub(crate) async fn launch_generate(state: &AppState, spec_id: &str, setup: SpecRunSetup, adjustment: Option<String>) -> Result<Spec, AppError>;
  pub(crate) async fn start_validate(state: &AppState, spec_id: &str) -> Result<Spec, AppError>;
  pub async fn handle_finished_runs(state: AppState, rx: tokio::sync::mpsc::UnboundedReceiver<AgentEntityContext>);
  ```
  - **`start_generate`** runs these steps:
    1. load the spec;
    2. `ensure_can_start_generate` (cheap, before the slow work);
    3. `prepare_spec_run`;
    4. `launch_generate`.
  - **`launch_generate`** runs these steps:
    1. `begin_generate_run`;
    2. build the prompt from the claimed spec, passing an `Adjustment` only when `has_pending_adjustment` holds:
       - previous spec: `current_spec()`;
       - previous tasks: `generated_tasks`;
       - gaps from `validation`;
       - messages: `generate_messages`;
    3. `spec_runner_options(id, setup, prompt, vec![])`;
    4. `start_spec_agent(previous_status)`.
  - **`start_validate`**: the same steps with `ensure_can_start_validate` / `begin_validate_run` / `build_validate_prompt` (brief, `current_spec()`, tasks).
  - **`handle_finished_runs`**:
    - For each `Spec` context: load the spec; if `needs_auto_validate`, call `start_validate`.
    - A `Conflict` means another run started first (for example, the user clicked Validate or sent a change). Log it at debug level and emit nothing.
    - On any other error, log a warning and `emit_error(id, "Could not start validation: {e}")` on the spec's stream.
    - `Task` contexts are ignored (phase 3).

**Route changes in `specs.rs`:**

| Route | Behavior |
|---|---|
| `POST /{id}/confirm-brief` | Steps: load → `prepare_spec_run` (an unavailable agent refuses the confirm and changes nothing) → `confirm_brief` → `launch_generate(None)`. If the launch fails after the confirm, `emit_error(id, "Could not start generate: {e}")` and still return **200** with the spec as stored. Response: the spec. |
| `POST /{id}/generate` (new) | `start_generate(None)` → `{"status":"generating"}` |
| `POST /{id}/validate` (new) | `start_validate` → `{"status":"generating"}` |
| `POST /{id}/override-validation` (new) | `record_validation_override` → the spec; `emit_change` |
| `POST /{id}/feedback` | Stage refine: unchanged. Stage generate\|validate: while running (agent tracked or status `generating`) → 409 `The agent is still running for this spec. Wait for it to finish.`; otherwise `start_generate(Some(message))` → `{"status":"agent_resumed"}`. Other stages → 400 `This spec no longer takes messages (stage: {stage}).` |
| `POST /{id}/refine` | Only stage refine, checked before anything else (no `prepare_spec_run`); otherwise 400 `Only a spec in the refine stage can run refine (stage: {stage}).` |
| `PATCH /{id}` | When `final_spec` is present and the stage is generate\|validate: status `generating` → 409 (same text as above). After the update, `mark_validation_stale`, in the same `db.call`. |
| log stream `ready_complete_message` | Refine → `Waiting for your answer`; Generate\|Validate → `Run finished`; others unchanged |

**Remove** the legacy run code in `specs.rs`:
- `refine_prompt`, `resume_prompt`, `launch_spec_run`, `set_generating`;
- the non-refine branches of `refine_spec` and `send_feedback`, including forwarding a running spec agent's stdin feedback.

**Wiring in `lib.rs`:**
1. `let (run_finished_tx, run_finished_rx) = tokio::sync::mpsc::unbounded_channel();`
2. `agent_svc.set_run_finished_sender(run_finished_tx);`
3. After `state` is built: `tokio::spawn(routes::spec_runs::handle_finished_runs(state.clone(), run_finished_rx));`

- [ ] **Step 1: Write the failing router tests** in `lib.rs`.
  - Add `migrated_test_state(dir)`. It is `test_state` with migrations run and a repository inserted, and is used to seed specs through `spec_service` (server-only fields set with `update_spec`).
  - Requests and expected responses:
    - `POST /api/specs/{id}/validate` on a validate-stage spec without tasks → 400 with `Generate the spec and tasks before validating.`
    - `POST /api/specs/{id}/override-validation` with no validation → 400 with `Validate the spec before sending it anyway.`
    - `POST /api/specs/{id}/refine` on stage validate → 400 with the refine-stage message.
    - `POST /api/specs/{id}/feedback` on stage validate with status generating → 409.
    - `PATCH /api/specs/{id}` with `final_spec` on validate/generating → 409.
    - The same PATCH on validate/ready with a validation → 200, and the body has `validation.stale == true`.
- [ ] **Step 2: Run** `cargo test --lib` → FAIL.
- [ ] **Step 3: Implement** the routes, the module, the wiring and the removals.
- [ ] **Step 4: Verify.** Run the whole crate (`cargo test`) and `cargo check` with no warnings. Run `grep -rn "build_spec_prompt\|extract_spec_from_output\|launch_spec_run" packages/server-rs/src`, which must find nothing.
- [ ] **Step 5: Commit** `feat(server): generate and validate routes, auto-validate after generate`.

### Task 7: Shared schemas, API client, hooks, stage helpers

**Files:**
- Modify:
  - `packages/shared/src/schemas/spec.schema.ts`
  - `packages/dashboard/src/features/specs/types/index.ts`
  - `src/lib/api-client.ts` (`specsApi`)
  - `features/specs/hooks/use-spec-actions.ts`
  - `features/specs/lib/stage.ts`
  - `src/test/fixtures.ts`
- Tests: `features/specs/lib/__tests__/stage.test.ts`, `features/specs/hooks/__tests__/use-spec-actions.test.tsx` (create).

**Interfaces:**
- **zod schemas:**
  - `GeneratedTaskSchema` `{id, title, description, user_story: string|null, touches: string[]}`
  - `GAP_KINDS = ['partial','missing']`, `GAP_ARTIFACTS = ['spec','tasks','brief']`
  - `ValidationGapSchema`
  - `ValidationSchema` `{iteration, coverage, gaps, covered, created_at, stale}`
  - `ValidationOverrideSchema` `{iteration, at}`
  - `SpecSchema` adds `generated_tasks`, `generate_messages` (`RefineMessageSchema[]`), `validation` (nullable) and `validation_override` (nullable).
  - Export the types and re-export them from `features/specs/types`.
- **`specsApi`:**
  - `generate(id)` → POST `/specs/{id}/generate`
  - `validate(id)` → POST `/specs/{id}/validate`
  - `overrideValidation(id)` → POST `/specs/{id}/override-validation`, returns `Spec`
- **Hooks:** `useGenerateSpec()`, `useValidateSpec()` and `useOverrideValidation()`. Each invalidates the detail and the lists on success, through the existing `invalidateSpec` helper.
- **`stage.ts`:**
  - `currentValidation(spec): Validation | null`: the validation when present and not stale.
  - `isOverridden(spec): boolean`: the override's iteration equals the current validation's iteration.
  - `canSendToTasks(spec): boolean`: true when all of these hold:
    - stage `validate`;
    - status `ready`;
    - there is a current validation;
    - it has 0 gaps, or `isOverridden`.
  - `getSteps`, in stage validate with status ready:
    - if `canSendToTasks`, validate is `done` and send is `current`;
    - otherwise, if the current validation has gaps, validate is `warning`.
  - `getListHint` (after the existing `failed` check; exact text and tone):

    | Stage | Condition | Text | Tone |
    |---|---|---|---|
    | generate | generating | `Breaking into tasks…` | info |
    | generate | cancelled | `Stopped` | muted |
    | generate | ready | `Ready to generate` | muted |
    | validate | generating | `Checking coverage…` | info |
    | validate | cancelled | `Stopped` | muted |
    | validate | no current validation | `Not validated` | warning |
    | validate | `canSendToTasks`, overridden with gaps | `Ready to send (override)` | success |
    | validate | `canSendToTasks` | `Ready to send` | success |
    | validate | gaps | `{n} gaps` / `1 gap` | warning |

    Remove the `Coming in the next phase` fallback.
- **Fixtures:** `createMockSpec` defaults the four new fields to `[]`, `[]`, `null` and `null`. Add `createMockGeneratedTask(overrides)` and `createMockValidation(overrides)`.

- [ ] **Step 1: Write the failing tests.**
  - A stage table test for every `getListHint` row above.
  - `getSteps`: validate with gaps → `warning`; overridden → validate `done` and send `current`; 0 gaps → the same; stale → validate `current`.
  - `canSendToTasks`: false when stale, false when generating, and false when the override belongs to an older iteration.
  - Hooks (MSW): each one POSTs to its endpoint.
- [ ] **Step 2: Run** `npm run build:shared`, then `npx vitest run src/features/specs/lib src/features/specs/hooks` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same tests → PASS, then `npx tsc --noEmit` (no new errors).
- [ ] **Step 5: Commit** `feat(dashboard): generate/validate API, hooks and stage helpers`.

### Task 8: Generate/validate building blocks

**Files** (in `packages/dashboard/src/features/specs/`):
- Create:
  - `lib/run-log.ts` (move `lastErrorMessage` here from `refine-stage.tsx` and import it there)
  - `components/workspace/spec-run-log.tsx`
  - `generated-spec-view.tsx`
  - `generated-task-list.tsx`
  - `validation-summary.tsx`
  - `adjust-conversation.tsx`
  - `confirmed-brief.tsx`
  - a test for each component in `components/workspace/__tests__/`

**Interfaces** (all English copy below is exact):
- **`SpecRunLog({ logs }: { logs: SpecLogEntry[] })`**
  - The newest entry is last; the area has a max height and scrolls.
  - Reuse `LogEntry` from `features/tasks/components/log-entry.tsx` if a `SpecLogEntry` maps onto its type; otherwise render a simple list colored by level.
  - Empty: `Waiting for the agent's first output…`.
- **`GeneratedSpecView({ spec, editable }: { spec: Spec; editable: boolean })`**
  - Renders `final_spec ?? draft_spec` with `Markdown` (`@/components/shared/markdown`).
  - When `editable`: `Edit` opens a textarea; `Save` calls `useUpdateSpec` with `{ final_spec: text }`; `Cancel` closes it.
  - `Save` is disabled when the text is unchanged or blank.
  - On success, toast `Spec saved. Validate it again before sending.`
  - Key the editor on the spec text, so a regenerated spec resets it.
- **`GeneratedTaskList({ tasks }: { tasks: GeneratedTask[] })`**
  - An ordered list. Each row shows the `id`, the title, a story badge (`US-1`, or `No story`) and `{n} files`.
  - Each row is a `Collapsible` (`@/components/ui/collapsible`) showing the description and the `touches` as code.
  - Empty: `No tasks yet.`
- **`ValidationSummary({ spec }: { spec: Spec })`** (rendered when the validate stage is not running):
  - Stale: `The spec changed since the last validation.` + button `Validate again` (`useValidateSpec`).
  - No validation: `Not validated yet.` + button `Validate`.
  - Current:
    - `Coverage {coverage}%`.
    - Gaps as `V001 · Missing · Tasks — description`, with kind and artifact labels capitalized, or `No gaps found.`
    - A collapsible `Covered ({n})` list.
  - Actions:
    - Gaps and not overridden: button `Send anyway` (`useOverrideValidation`; errors go to a `sonner` toast), plus the text `Or ask for changes in the chat to close the gaps.`
    - Overridden: `You chose to send with {n} gap(s).`
    - `canSendToTasks`: a **disabled** `Send to Tasks` button and the text `Arrives in the next phase.`
- **`AdjustConversation({ spec }: { spec: Spec })`**
  - Shows `generate_messages`: agent turns via `Markdown`, user turns as plain text.
  - The textarea placeholder is `Ask for changes…`. It sends through `useSpecFeedback`; on success it clears the input and invalidates the detail and the lists.
  - While `status === 'generating'`, it is disabled with `Agent is working…`.
  - Errors go to a toast with the server message.
  - Empty history: `Ask for changes to the spec or the tasks. The agent regenerates both, then validation runs again.`
- **`ConfirmedBrief({ spec }: { spec: Spec })`**
  - A collapsible `Confirmed brief` rendered with `Markdown`.
  - An `Edit brief` button (`useReopenBrief`), disabled while generating.

- [ ] **Step 1: Write the failing tests.**
  - `Save` sends PATCH `{final_spec}` and shows the toast; `Save` is disabled when nothing changed.
  - The task list shows `T001`, `US-1`, `No story` and `2 files`, and expands to show the touches.
  - `ValidationSummary`:
    - stale → `Validate again` POSTs `/validate`;
    - gaps → `Send anyway` POSTs `/override-validation` and is gone once overridden;
    - 0 gaps → `Send to Tasks` is disabled with `Arrives in the next phase.`;
    - each gap line renders as specified.
  - `AdjustConversation` is disabled while generating, and sending POSTs `/feedback`.
  - `ConfirmedBrief`: `Edit brief` POSTs `/reopen-brief`.
  - `SpecRunLog` shows the empty text and the entries.
- [ ] **Step 2: Run** `npx vitest run src/features/specs/components/workspace` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the same tests → PASS. `refine-stage` tests still pass.
- [ ] **Step 5: Commit** `feat(dashboard): generate and validate panel components`.

### Task 9: Generate and Validate stages in the spec panel

**Files:**
- Create: `components/workspace/generate-stage.tsx`, `validate-stage.tsx`, and their tests.
- Modify: `spec-panel.tsx` (`StageContent`).
- Delete: `stage-placeholder.tsx` and every reference to it.

**Layout and behavior.** Both stages use the same layout as `RefineStage`: a main column, plus an aside (`lg:w-80`) holding `ConfirmedBrief` and `AdjustConversation`. Each stage calls `useSpecSSE({ specId, status })` once and mounts no other stream.
- **`GenerateStage` main column:**
  - `generating`: `Breaking the brief into a spec and tasks…` + `SpecRunLog`.
  - `failed`: `Agent run failed` + the reason from `lastErrorMessage(logs)` + `Retry` (`useGenerateSpec`).
  - `cancelled`: `Stopped` + `Retry`.
  - `ready`: `Ready to generate` + `Generate`.
  - Below, when a previous version exists (`final_spec ?? draft_spec` and tasks), a `Previous version` section with `GeneratedSpecView editable={false}` and `GeneratedTaskList`.
- **`ValidateStage` main column:**
  - `generating`: `Checking the spec and tasks against the brief…` + `SpecRunLog`.
  - `failed` / `cancelled`: the reason + `Retry` (`useValidateSpec`).
  - `ready`: `ValidationSummary`.
  - Then a `Spec document` section (`GeneratedSpecView`, editable unless generating) and a `Tasks ({n})` section (`GeneratedTaskList`).
- **`StageContent`:** `generate` → `GenerateStage`, `validate` → `ValidateStage`.

- [ ] **Step 1: Write the failing tests.**
  - Each status of each stage renders its text and button.
  - Retry POSTs `/generate` in stage generate and `/validate` in stage validate.
  - An SSE `error` event shows its message in the failed box.
  - Validate/ready with a stale validation shows `Validate again`.
  - `spec-panel` renders the right stage component for generate and validate.
- [ ] **Step 2: Run** `npx vitest run src/features/specs` → FAIL.
- [ ] **Step 3: Implement**, then delete `stage-placeholder.tsx`. `grep -rn "StagePlaceholder\|stage-placeholder" src` must find nothing.
- [ ] **Step 4: Run** the whole dashboard suite (`npx vitest run`) and `npx tsc --noEmit` (16 errors, none new) → PASS.
- [ ] **Step 5: Commit** `feat(dashboard): generate and validate stages in the spec panel`.
